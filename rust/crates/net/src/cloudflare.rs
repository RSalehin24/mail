//! Cloudflare's DNS API for one zone (the boot address update now, ACME DNS-01 in 7.1), with
//! the zone DNS-edit token (D-191). Replies are read for what is needed; the token never
//! appears in an error.

use http_body_util::Full;
use hyper::body::Bytes;
use mailadmin_core::Secret;
use serde_json::{Value, json};

use crate::{HttpsClient, HttpsError};

const API: &str = "https://api.cloudflare.com/client/v4";
/// Cloudflare's zone and record identifiers: 32 lower-case hex digits.
const ID_LENGTH: usize = 32;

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
            zone: zone.to_owned(),
            token,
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
        let uri = format!("{API}/zones/{}/{path}", self.zone);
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

/// The records of a list reply.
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
    fn identifiers_are_32_lower_case_hex_digits() {
        assert!(is_cloudflare_id(ID));
        assert!(!is_cloudflare_id(&ID.to_uppercase()));
        assert!(!is_cloudflare_id(&ID[1..]));
        assert!(!is_cloudflare_id("0123456789abcdef0123456789abcde/"));
    }
}
