//! An S3 client for Cloudflare R2 (7.8, 02 section 11 step 3): PUT, GET, HEAD, LIST and
//! DELETE of objects in one bucket, signed with AWS Signature Version 4 (HMAC-SHA256 from the
//! crypto provider already in the binary), over the HTTPS client with its limits. Path-style
//! addresses (`https://<endpoint>/<bucket>/<key>`); keys are restricted to characters that need
//! no encoding, so the canonical request is the path itself.

use aws_lc_rs::{digest, hmac};
use http_body_util::Full;
use hyper::body::Bytes;
use mailadmin_core::{Secret, hex};

use crate::{HttpsClient, HttpsError};

const SERVICE: &str = "s3";
const ALGORITHM: &str = "AWS4-HMAC-SHA256";
/// The headers every request signs, in canonical order.
const SIGNED_HEADERS: &str = "host;x-amz-content-sha256;x-amz-date";
/// Objects listed per request (the S3 maximum).
const LIST_PAGE: usize = 1000;

/// An access key for the bucket.
#[derive(Debug, Clone)]
pub struct S3Credentials {
    /// The access key id.
    pub access_key_id: String,
    /// The secret access key.
    pub secret_access_key: Secret<String>,
}

/// Where the bucket is.
#[derive(Debug, Clone)]
pub struct BucketAddress {
    /// The endpoint host, for example `<account>.r2.cloudflarestorage.com` (with `:port` in
    /// tests).
    pub endpoint: String,
    /// The bucket's name.
    pub bucket: String,
    /// The signing region; R2 uses `auto`.
    pub region: String,
}

/// Why a request failed. The messages never carry credentials or bodies.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum S3Error {
    /// The request failed or timed out.
    #[error("storage unreachable: {0}")]
    Unreachable(#[from] HttpsError),
    /// The storage refused it.
    #[error("storage refused the request (HTTP {0})")]
    Refused(u16),
    /// A key with characters this client does not send.
    #[error("invalid object key")]
    InvalidKey,
    /// A reply this client cannot read.
    #[error("unexpected reply from storage")]
    Unexpected,
}

/// One listed object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// Its key.
    pub key: String,
    /// Its size in bytes.
    pub size: u64,
}

/// One bucket with its key.
#[derive(Debug, Clone)]
pub struct Bucket {
    address: BucketAddress,
    credentials: S3Credentials,
    https: HttpsClient,
}

/// The parts of a request that are signed.
#[derive(Debug, Clone, Copy)]
struct Signed<'a> {
    method: &'a str,
    path: &'a str,
    query: &'a str,
    host: &'a str,
    payload_sha256: &'a str,
    /// `YYYYMMDDTHHMMSSZ`.
    timestamp: &'a str,
}

impl Bucket {
    /// The bucket at `address`, signing with `credentials`, over `https`.
    #[must_use]
    pub fn new(address: BucketAddress, credentials: S3Credentials, https: HttpsClient) -> Self {
        Self {
            address,
            credentials,
            https,
        }
    }

    /// Stores `bytes` under `key`.
    pub async fn put(&self, key: &str, bytes: Vec<u8>) -> Result<(), S3Error> {
        self.call("PUT", (key, ""), bytes).await.map(|_| ())
    }

    /// The object, or `None` if there is none.
    pub async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, S3Error> {
        match self.call("GET", (key, ""), Vec::new()).await {
            Ok(body) => Ok(Some(body)),
            Err(S3Error::Refused(404)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Whether the object exists.
    pub async fn exists(&self, key: &str) -> Result<bool, S3Error> {
        match self.call("HEAD", (key, ""), Vec::new()).await {
            Ok(_) => Ok(true),
            Err(S3Error::Refused(404)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Removes the object; one that is not there is fine.
    pub async fn delete(&self, key: &str) -> Result<(), S3Error> {
        match self.call("DELETE", (key, ""), Vec::new()).await {
            Ok(_) | Err(S3Error::Refused(404)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Every object whose key starts with `prefix`, in key order.
    pub async fn list(&self, prefix: &str) -> Result<Vec<Listed>, S3Error> {
        check_key(prefix, true)?;
        let mut found = Vec::new();
        let mut after: Option<String> = None;
        loop {
            // Query parameters sorted by name, values encoded, as the canonical request needs.
            let mut query = format!(
                "list-type=2&max-keys={LIST_PAGE}&prefix={}",
                encode_value(prefix)
            );
            if let Some(start) = &after {
                query.push_str(&format!("&start-after={}", encode_value(start)));
            }
            let body = self.call("GET", ("", &query), Vec::new()).await?;
            let text = std::str::from_utf8(&body).map_err(|_| S3Error::Unexpected)?;
            let page = parse_listing(text)?;
            let truncated = text.contains("<IsTruncated>true</IsTruncated>");
            after = page.last().map(|listed| listed.key.clone());
            found.extend(page);
            if !truncated || after.is_none() {
                return Ok(found);
            }
        }
    }

    /// One signed request; returns the body of a `2xx` reply.
    async fn call(
        &self,
        method: &str,
        (key, query): (&str, &str),
        body: Vec<u8>,
    ) -> Result<Vec<u8>, S3Error> {
        check_key(key, true)?;
        let path = if key.is_empty() {
            format!("/{}", self.address.bucket)
        } else {
            format!("/{}/{key}", self.address.bucket)
        };
        let payload_sha256 = hex(digest::digest(&digest::SHA256, &body).as_ref());
        let timestamp = timestamp_now();
        let signed = Signed {
            method,
            path: &path,
            query,
            host: &self.address.endpoint,
            payload_sha256: &payload_sha256,
            timestamp: &timestamp,
        };
        let authorization = authorization(&signed, &self.address.region, &self.credentials);
        let uri = if query.is_empty() {
            format!("https://{}{path}", self.address.endpoint)
        } else {
            format!("https://{}{path}?{query}", self.address.endpoint)
        };
        let request = hyper::Request::builder()
            .method(method)
            .uri(uri)
            .header("host", &self.address.endpoint)
            .header("x-amz-content-sha256", &payload_sha256)
            .header("x-amz-date", &timestamp)
            .header("authorization", authorization)
            .body(Full::new(Bytes::from(body)))
            .map_err(|_| S3Error::Unexpected)?;
        let reply = self.https.send(request).await?;
        if (200..300).contains(&reply.status) {
            Ok(reply.body)
        } else {
            Err(S3Error::Refused(reply.status))
        }
    }
}

/// Keys of letters, digits and `-_./`, not starting with `/` and without `..`; they need no
/// percent-encoding. An empty key names the bucket (when `empty_ok`).
fn check_key(key: &str, empty_ok: bool) -> Result<(), S3Error> {
    let characters = key
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"-_./".contains(&byte));
    let shaped = !key.starts_with('/') && !key.contains("..") && key.len() <= 512;
    if characters && shaped && (empty_ok || !key.is_empty()) {
        Ok(())
    } else {
        Err(S3Error::InvalidKey)
    }
}

/// A query value as SigV4 and the URL need it: our keys only need `/` encoded.
fn encode_value(value: &str) -> String {
    value.replace('/', "%2F")
}

/// The `Authorization` header of a request (AWS Signature Version 4).
fn authorization(signed: &Signed<'_>, region: &str, credentials: &S3Credentials) -> String {
    let date = signed.timestamp.get(..8).unwrap_or_default();
    let scope = format!("{date}/{region}/{SERVICE}/aws4_request");
    let canonical = format!(
        "{}\n{}\n{}\nhost:{}\nx-amz-content-sha256:{}\nx-amz-date:{}\n\n{SIGNED_HEADERS}\n{}",
        signed.method,
        signed.path,
        signed.query,
        signed.host,
        signed.payload_sha256,
        signed.timestamp,
        signed.payload_sha256
    );
    let to_sign = format!(
        "{ALGORITHM}\n{}\n{scope}\n{}",
        signed.timestamp,
        hex(digest::digest(&digest::SHA256, canonical.as_bytes()).as_ref())
    );
    let secret = format!("AWS4{}", credentials.secret_access_key.expose());
    let key = [date, region, SERVICE, "aws4_request"]
        .iter()
        .fold(secret.into_bytes(), |key, part| mac(&key, part.as_bytes()));
    let signature = hex(&mac(&key, to_sign.as_bytes()));
    format!(
        "{ALGORITHM} Credential={}/{scope}, SignedHeaders={SIGNED_HEADERS}, Signature={signature}",
        credentials.access_key_id
    )
}

fn mac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&key, data).as_ref().to_vec()
}

/// Now as `YYYYMMDDTHHMMSSZ`.
fn timestamp_now() -> String {
    let now = time::OffsetDateTime::now_utc();
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

/// The `<Key>` and `<Size>` of each `<Contents>` of a `ListObjectsV2` reply.
fn parse_listing(text: &str) -> Result<Vec<Listed>, S3Error> {
    let mut found = Vec::new();
    for contents in text.split("<Contents>").skip(1) {
        let field = |name: &str| {
            let open = format!("<{name}>");
            let close = format!("</{name}>");
            let start = contents.find(&open)? + open.len();
            let end = contents.get(start..)?.find(&close)? + start;
            contents.get(start..end)
        };
        let key = field("Key").ok_or(S3Error::Unexpected)?;
        let size = field("Size")
            .and_then(|size| size.parse().ok())
            .ok_or(S3Error::Unexpected)?;
        // Our keys need no XML escapes; anything else is not ours.
        check_key(key, false).map_err(|_| S3Error::Unexpected)?;
        found.push(Listed {
            key: key.to_owned(),
            size,
        });
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AWS's "GET Bucket Lifecycle" example (S3 API reference, "Signature Calculations for the
    /// Authorization Header"), which signs exactly the three headers this client signs.
    #[test]
    fn the_signature_matches_the_aws_example() {
        let credentials = S3Credentials {
            access_key_id: "AKIAIOSFODNN7EXAMPLE".to_owned(),
            secret_access_key: Secret::new("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_owned()),
        };
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let signed = Signed {
            method: "GET",
            path: "/",
            query: "lifecycle=",
            host: "examplebucket.s3.amazonaws.com",
            payload_sha256: empty,
            timestamp: "20130524T000000Z",
        };
        let header = authorization(&signed, "us-east-1", &credentials);
        assert_eq!(
            header,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, \
             SignedHeaders=host;x-amz-content-sha256;x-amz-date, \
             Signature=fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543"
        );
    }

    #[test]
    fn keys_that_would_need_encoding_are_refused() {
        for good in ["data/ab12", "manifests/2026-12-03T03.json", ""] {
            assert_eq!(check_key(good, true), Ok(()), "{good}");
        }
        for bad in ["/x", "a/../b", "a b", "a?b", "a%20", "ä"] {
            assert_eq!(check_key(bad, true), Err(S3Error::InvalidKey), "{bad}");
        }
        assert_eq!(check_key("", false), Err(S3Error::InvalidKey));
    }

    #[test]
    fn a_listing_gives_keys_and_sizes() {
        let reply = "<ListBucketResult><IsTruncated>false</IsTruncated>\
            <Contents><Key>data/aa</Key><LastModified>x</LastModified><Size>12</Size></Contents>\
            <Contents><Key>data/bb</Key><Size>3</Size></Contents></ListBucketResult>";
        assert_eq!(
            parse_listing(reply),
            Ok(vec![
                Listed {
                    key: "data/aa".to_owned(),
                    size: 12
                },
                Listed {
                    key: "data/bb".to_owned(),
                    size: 3
                },
            ])
        );
        assert_eq!(encode_value("data/"), "data%2F");
        let escaped = "<Contents><Key>a&amp;b</Key><Size>1</Size></Contents>";
        assert_eq!(parse_listing(escaped), Err(S3Error::Unexpected));
    }
}
