//! Brevo's sender-domain API (7.15, D-232): add a domain, read the DNS records Brevo wants for
//! it, ask Brevo to authenticate it, and delete it. Uses the owner's API key (header
//! `api-key`); the key never appears in an error. Shapes follow developers.brevo.com
//! (createdomain, getdomainconfiguration, authenticatedomain, deletedomain).

use http_body_util::Full;
use hyper::body::Bytes;
use mailadmin_core::Secret;
use serde_json::{Value, json};

use crate::{HttpsClient, HttpsError};

const API: &str = "https://api.brevo.com/v3";
const BAD_REQUEST: u16 = 400;
const NOT_FOUND: u16 = 404;
/// The record Brevo suggests for DMARC; subdomains keep the primary's stricter policy instead.
const DMARC_KEY: &str = "dmarc_record";

/// A DNS record Brevo asks for, with its full name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrevoRecord {
    /// `TXT` or `CNAME`.
    pub kind: String,
    /// The full name, for example `brevo1._domainkey.library.rsalehin24.me`.
    pub name: String,
    /// The value.
    pub content: String,
}

/// A domain as Brevo has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrevoDomain {
    /// Whether Brevo has authenticated it.
    pub authenticated: bool,
    /// The records it needs, DMARC left out.
    pub records: Vec<BrevoRecord>,
}

/// Why the API could not be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BrevoError {
    /// The request failed or timed out.
    #[error("Brevo unreachable: {0}")]
    Unreachable(#[from] HttpsError),
    /// Brevo refused it.
    #[error("Brevo refused the request (HTTP {0})")]
    Refused(u16),
    /// The reply was not what the API documents.
    #[error("Brevo sent an unexpected reply")]
    Unexpected,
}

/// The sender domains of one Brevo account.
#[derive(Debug, Clone)]
pub struct BrevoDomains {
    https: HttpsClient,
    api: String,
    key: Secret<String>,
}

impl BrevoDomains {
    /// The account of `key`.
    #[must_use]
    pub fn new(https: HttpsClient, key: Secret<String>) -> Self {
        Self {
            https,
            api: API.to_owned(),
            key,
        }
    }

    /// The same API at another address (a test double).
    #[must_use]
    pub fn with_api(mut self, api: &str) -> Self {
        api.clone_into(&mut self.api);
        self
    }

    /// Adds `domain` to the account; one already there is read instead.
    pub async fn add(&self, domain: &str) -> Result<BrevoDomain, BrevoError> {
        let body = json!({ "name": domain });
        match self.call("POST", "senders/domains", Some(&body)).await {
            Ok(_) | Err(BrevoError::Refused(BAD_REQUEST)) => self.read(domain).await,
            Err(error) => Err(error),
        }
    }

    /// The domain's state and records.
    pub async fn read(&self, domain: &str) -> Result<BrevoDomain, BrevoError> {
        let reply = self
            .call("GET", &format!("senders/domains/{domain}"), None)
            .await?;
        parse_domain(&reply, domain)
    }

    /// Asks Brevo to check the records; `false` while they are not visible to it yet.
    pub async fn authenticate(&self, domain: &str) -> Result<bool, BrevoError> {
        let path = format!("senders/domains/{domain}/authenticate");
        match self.call("PUT", &path, None).await {
            Ok(_) => Ok(true),
            Err(BrevoError::Refused(BAD_REQUEST)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Removes `domain` from the account; one already gone counts as removed.
    pub async fn delete(&self, domain: &str) -> Result<(), BrevoError> {
        match self
            .call("DELETE", &format!("senders/domains/{domain}"), None)
            .await
        {
            Ok(_) | Err(BrevoError::Refused(NOT_FOUND)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, BrevoError> {
        if !path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/.-".contains(&byte))
        {
            return Err(BrevoError::Unexpected);
        }
        let bytes = body.map(Value::to_string).unwrap_or_default();
        let request = hyper::Request::builder()
            .method(method)
            .uri(format!("{}/{path}", self.api))
            .header("api-key", self.key.expose())
            .header("accept", "application/json")
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(bytes)))
            .map_err(|_| BrevoError::Unexpected)?;
        let reply = self.https.send(request).await?;
        if !(200..300).contains(&reply.status) {
            return Err(BrevoError::Refused(reply.status));
        }
        if reply.body.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&reply.body).map_err(|_| BrevoError::Unexpected)
    }
}

/// A domain configuration reply; every record but DMARC, with full names under `domain`.
fn parse_domain(reply: &Value, domain: &str) -> Result<BrevoDomain, BrevoError> {
    let authenticated = reply
        .get("authenticated")
        .and_then(Value::as_bool)
        .ok_or(BrevoError::Unexpected)?;
    let entries = reply
        .get("dns_records")
        .and_then(Value::as_object)
        .ok_or(BrevoError::Unexpected)?;
    let records = entries
        .iter()
        .filter(|(key, _)| key.as_str() != DMARC_KEY)
        .map(|(_, record)| parse_record(record, domain))
        .collect::<Option<Vec<_>>>()
        .ok_or(BrevoError::Unexpected)?;
    Ok(BrevoDomain {
        authenticated,
        records,
    })
}

fn parse_record(record: &Value, domain: &str) -> Option<BrevoRecord> {
    let text = |key: &str| record.get(key).and_then(Value::as_str);
    let kind = text("type")?.to_ascii_uppercase();
    if kind != "TXT" && kind != "CNAME" {
        return None;
    }
    Some(BrevoRecord {
        kind,
        name: full_name(text("host_name")?, domain)?,
        content: text("value")?.trim().to_owned(),
    })
}

/// Brevo gives names relative to the domain (`@`, `mail._domainkey`); a full name under the
/// domain is taken as it is. Anything outside the domain is refused.
fn full_name(host: &str, domain: &str) -> Option<String> {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let name = if host.is_empty() || host == "@" {
        domain.to_owned()
    } else if host == domain || host.ends_with(&format!(".{domain}")) {
        host
    } else {
        format!("{host}.{domain}")
    };
    name.bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_.".contains(&byte))
        .then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIBRARY: &str = "library.rsalehin24.me";

    #[test]
    fn a_configuration_gives_full_names_and_leaves_dmarc_out() {
        let reply = json!({ "domain": LIBRARY, "verified": false, "authenticated": false,
        "dns_records": {
            "brevo_code": { "host_name": "@", "type": "TXT", "value": "brevo-code:abc", "status": false },
            "dkim_record": { "host_name": "mail._domainkey", "type": "TXT", "value": "k=rsa; p=MIG", "status": false },
            "dmarc_record": { "host_name": "_dmarc", "type": "TXT", "value": "v=DMARC1; p=none", "status": false },
        }});
        let domain = parse_domain(&reply, LIBRARY).expect("domain");
        assert!(!domain.authenticated);
        let names: Vec<&str> = domain
            .records
            .iter()
            .map(|record| record.name.as_str())
            .collect();
        assert_eq!(names, [LIBRARY, "mail._domainkey.library.rsalehin24.me"]);
    }

    #[test]
    fn names_already_full_are_kept_and_odd_records_refused() {
        assert_eq!(
            full_name("brevo1._domainkey.library.rsalehin24.me.", LIBRARY).as_deref(),
            Some("brevo1._domainkey.library.rsalehin24.me")
        );
        assert_eq!(full_name("bad name", LIBRARY), None);
        let reply = json!({ "authenticated": true, "dns_records": {
            "dkim_record": { "host_name": "x", "type": "A", "value": "192.0.2.1" } } });
        assert_eq!(parse_domain(&reply, LIBRARY), Err(BrevoError::Unexpected));
        assert_eq!(
            parse_domain(&json!({ "dns_records": {} }), LIBRARY),
            Err(BrevoError::Unexpected)
        );
    }
}
