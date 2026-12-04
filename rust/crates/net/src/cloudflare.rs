//! Cloudflare's DNS API for one zone (the boot address update, a subdomain's records in 7.15,
//! ACME DNS-01 in 7.1), with the zone DNS-edit token (D-191, D-232). Replies are read for what
//! is needed; the token never appears in an error.

use http_body_util::Full;
use hyper::body::Bytes;
use mailadmin_core::Secret;
use serde_json::{Value, json};

use crate::{HttpsClient, HttpsError};

const API: &str = "https://api.cloudflare.com/client/v4";
/// Cloudflare's zone and record identifiers: 32 lower-case hex digits.
const ID_LENGTH: usize = 32;
const NOT_FOUND: u16 = 404;
const MAX_NAME_LENGTH: usize = 253;

/// One A record as Cloudflare has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ARecord {
    /// Cloudflare's identifier.
    pub id: String,
    /// The full name, for example `mail.rsalehin24.me`.
    pub name: String,
    /// The address.
    pub content: String,
    /// Seconds; `1` is Cloudflare's "automatic".
    pub ttl: u64,
    /// Whether Cloudflare proxies it.
    pub proxied: bool,
}

/// Any DNS record as Cloudflare has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsRecord {
    /// Cloudflare's identifier.
    pub id: String,
    /// `MX`, `TXT`, `CNAME`, ...
    pub kind: String,
    /// The full name.
    pub name: String,
    /// The value.
    pub content: String,
}

/// A record to create (TTL automatic, never proxied).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRecord {
    /// `MX`, `TXT` or `CNAME`.
    pub kind: String,
    /// The full name.
    pub name: String,
    /// The value.
    pub content: String,
    /// The MX priority.
    pub priority: Option<u16>,
}

/// Why the API could not be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CloudflareError {
    /// The request failed or timed out.
    #[error("Cloudflare unreachable: {0}")]
    Unreachable(#[from] HttpsError),
    /// Cloudflare refused it (status shown; the reply may name the token, so it is not kept).
    #[error("Cloudflare refused the request (HTTP {0})")]
    Refused(u16),
    /// The reply was not what the API documents.
    #[error("Cloudflare sent an unexpected reply")]
    Unexpected,
}

/// The DNS records of one zone.
#[derive(Debug, Clone)]
pub struct CloudflareDns {
    https: HttpsClient,
    api: String,
    zone: String,
    token: Secret<String>,
}

/// Whether `id` looks like a Cloudflare zone or record identifier.
#[must_use]
pub fn is_cloudflare_id(id: &str) -> bool {
    id.len() == ID_LENGTH
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl CloudflareDns {
    /// The zone `zone` (checked with `is_cloudflare_id` by the caller) with `token`.
    #[must_use]
    pub fn new(https: HttpsClient, zone: &str, token: Secret<String>) -> Self {
        Self {
            https,
            api: API.to_owned(),
            zone: zone.to_owned(),
            token,
        }
    }

    /// The same API at another address (a test double).
    #[must_use]
    pub fn with_api(mut self, api: &str) -> Self {
        api.clone_into(&mut self.api);
        self
    }

    /// Every record named exactly `name`, of any type.
    pub async fn records(&self, name: &str) -> Result<Vec<DnsRecord>, CloudflareError> {
        if !is_record_name(name) {
            return Err(CloudflareError::Unexpected);
        }
        let reply = self
            .call("GET", &format!("dns_records?name={name}&per_page=50"), None)
            .await?;
        let records = parse_any(&reply)?;
        if records.iter().any(|record| record.name != name) {
            return Err(CloudflareError::Unexpected);
        }
        Ok(records)
    }

    /// Creates `record`; returns its identifier.
    pub async fn create(&self, record: &NewRecord) -> Result<String, CloudflareError> {
        let mut body = json!({
            "type": record.kind, "name": record.name, "content": record.content,
            "ttl": 1, "proxied": false,
        });
        if let (Some(priority), Some(fields)) = (record.priority, body.as_object_mut()) {
            fields.insert("priority".to_owned(), json!(priority));
        }
        let reply = self.call("POST", "dns_records", Some(&body)).await?;
        reply
            .get("result")
            .and_then(|result| result.get("id"))
            .and_then(Value::as_str)
            .filter(|id| is_cloudflare_id(id))
            .map(str::to_owned)
            .ok_or(CloudflareError::Unexpected)
    }

    /// Deletes the record `id`; one already gone counts as deleted.
    pub async fn delete(&self, id: &str) -> Result<(), CloudflareError> {
        if !is_cloudflare_id(id) {
            return Err(CloudflareError::Unexpected);
        }
        match self
            .call("DELETE", &format!("dns_records/{id}"), None)
            .await
        {
            Ok(_) | Err(CloudflareError::Refused(NOT_FOUND)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// The A records named exactly `name`.
    pub async fn a_records(&self, name: &str) -> Result<Vec<ARecord>, CloudflareError> {
        if !mailadmin_core::is_domain(name) {
            return Err(CloudflareError::Unexpected);
        }
        let path = format!("dns_records?type=A&name={name}&per_page=5");
        let reply = self.call("GET", &path, None).await?;
        let records = parse_records(&reply)?;
        // Only what was asked for may be changed, whatever the filter did.
        if records.iter().any(|record| record.name != name) {
            return Err(CloudflareError::Unexpected);
        }
        Ok(records)
    }

    /// Points `record` at `content`, keeping its name, TTL and proxying.
    pub async fn set_a(&self, record: &ARecord, content: &str) -> Result<(), CloudflareError> {
        if !is_cloudflare_id(&record.id) {
            return Err(CloudflareError::Unexpected);
        }
        let body = json!({
            "type": "A", "name": record.name, "content": content,
            "ttl": record.ttl, "proxied": record.proxied,
        });
        let path = format!("dns_records/{}", record.id);
        self.call("PUT", &path, Some(&body)).await.map(|_| ())
    }

    /// One call below the zone; a reply without `success: true` is refused.
    async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, CloudflareError> {
        let uri = format!("{}/zones/{}/{path}", self.api, self.zone);
        let bytes = body.map(Value::to_string).unwrap_or_default();
        let request = hyper::Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {}", self.token.expose()))
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(bytes)))
            .map_err(|_| CloudflareError::Unexpected)?;
        let reply = self.https.send(request).await?;
        if !(200..300).contains(&reply.status) {
            return Err(CloudflareError::Refused(reply.status));
        }
        let value: Value =
            serde_json::from_slice(&reply.body).map_err(|_| CloudflareError::Unexpected)?;
        if value.get("success") == Some(&Value::Bool(true)) {
            Ok(value)
        } else {
            Err(CloudflareError::Refused(reply.status))
        }
    }
}

/// A DNS name as it may be put in a query string: lower-case letters, digits, `-`, `_` and
/// dots, at most 253 characters (`_`-names such as DKIM keys are not host names).
fn is_record_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LENGTH
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_.".contains(&byte)
        })
}

/// The records of a list reply, of any type.
fn parse_any(reply: &Value) -> Result<Vec<DnsRecord>, CloudflareError> {
    let items = reply
        .get("result")
        .and_then(Value::as_array)
        .ok_or(CloudflareError::Unexpected)?;
    items
        .iter()
        .map(|item| {
            let text = |key: &str| item.get(key).and_then(Value::as_str).map(str::to_owned);
            Some(DnsRecord {
                id: text("id").filter(|id| is_cloudflare_id(id))?,
                kind: text("type")?,
                name: text("name")?,
                content: text("content")?,
            })
        })
        .collect::<Option<_>>()
        .ok_or(CloudflareError::Unexpected)
}

/// The A records of a list reply.
fn parse_records(reply: &Value) -> Result<Vec<ARecord>, CloudflareError> {
    let items = reply
        .get("result")
        .and_then(Value::as_array)
        .ok_or(CloudflareError::Unexpected)?;
    items
        .iter()
        .map(|item| {
            let text = |key: &str| item.get(key).and_then(Value::as_str).map(str::to_owned);
            if text("type").as_deref() != Some("A") {
                return None;
            }
            Some(ARecord {
                id: text("id").filter(|id| is_cloudflare_id(id))?,
                name: text("name")?,
                content: text("content")?,
                ttl: item.get("ttl").and_then(Value::as_u64)?,
                proxied: item.get("proxied").and_then(Value::as_bool)?,
            })
        })
        .collect::<Option<_>>()
        .ok_or(CloudflareError::Unexpected)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn a_list_reply_gives_its_records() {
        let reply = json!({ "success": true, "result": [
            { "id": ID, "type": "A", "name": "mail.rsalehin24.me", "content": "192.0.2.7",
              "ttl": 1, "proxied": false },
        ]});
        let records = parse_records(&reply).expect("records");
        assert_eq!(
            records,
            [ARecord {
                id: ID.to_owned(),
                name: "mail.rsalehin24.me".to_owned(),
                content: "192.0.2.7".to_owned(),
                ttl: 1,
                proxied: false,
            }]
        );
    }

    #[test]
    fn an_odd_list_reply_is_refused() {
        for reply in [
            json!({ "success": true }),
            json!({ "success": true, "result": [{ "id": "../x", "name": "a", "content": "b",
                     "ttl": 1, "proxied": false }] }),
            json!({ "success": true, "result": [{ "id": ID, "type": "A", "name": "a", "content": "b" }] }),
            json!({ "success": true, "result": [{ "id": ID, "type": "AAAA", "name": "a",
                     "content": "::1", "ttl": 1, "proxied": false }] }),
        ] {
            assert_eq!(parse_records(&reply), Err(CloudflareError::Unexpected));
        }
    }

    #[test]
    fn a_list_of_any_records_gives_each_type() {
        let reply = json!({ "success": true, "result": [
            { "id": ID, "type": "MX", "name": "library.rsalehin24.me", "content": "mail.rsalehin24.me" },
            { "id": ID, "type": "TXT", "name": "library.rsalehin24.me", "content": "v=spf1 ~all" },
        ]});
        let kinds: Vec<String> = parse_any(&reply)
            .expect("records")
            .into_iter()
            .map(|record| record.kind)
            .collect();
        assert_eq!(kinds, ["MX", "TXT"]);
        assert!(is_record_name("brevo1._domainkey.library.rsalehin24.me"));
        assert!(!is_record_name("a&b") && !is_record_name("") && !is_record_name("A.example"));
        assert_eq!(
            parse_any(
                &json!({ "success": true, "result": [{ "id": "x", "type": "MX", "name": "a", "content": "b" }] })
            ),
            Err(CloudflareError::Unexpected)
        );
    }

    #[test]
    fn identifiers_are_32_lower_case_hex_digits() {
        assert!(is_cloudflare_id(ID));
        assert!(!is_cloudflare_id(&ID.to_uppercase()));
        assert!(!is_cloudflare_id(&ID[1..]));
        assert!(!is_cloudflare_id("0123456789abcdef0123456789abcde/"));
    }
}
