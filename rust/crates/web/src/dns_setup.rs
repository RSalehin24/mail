//! Automatic DNS for subdomains (7.15, D-231, D-232). With the Cloudflare zone and its
//! DNS-edit token saved (sealed), adding a subdomain publishes its MX and SPF records and,
//! with the Brevo API key saved, adds the domain to Brevo, publishes the records Brevo asks for
//! (DMARC left to the primary's policy) and asks Brevo to authenticate it, retrying in the
//! background until Brevo sees them. Deleting the subdomain removes exactly the records the
//! server created and the domain in Brevo.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use mailadmin_core::Secret;
use mailadmin_net::{BrevoDomains, CloudflareDns, HttpsClient, NewRecord, is_cloudflare_id};
use mailadmin_store::{CreatedRecord, DomainSetup, Store};
use serde_json::{Value, json};

use crate::keys::SecretKeys;
use crate::relay_desk::RelayDesk;

const TOKEN_PURPOSE: &str = "cloudflare-dns-token";
const MX_PRIORITY: u16 = 10;
const SPF: &str = "v=spf1 include:spf.brevo.com ~all";
const MAX_TOKEN_LENGTH: usize = 200;
/// How long Brevo may take to see published records before the setup is called failed.
const AUTHENTICATION_WINDOW_SECONDS: i64 = 24 * 60 * 60;
/// How often waiting domains are retried.
const RETRY_EVERY: Duration = Duration::from_secs(60);
/// The note a domain set up without Brevo carries.
pub const NO_BREVO_KEY: &str = "No Brevo API key saved: authenticate the domain in Brevo";

/// Why a setup step could not be done.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SetupError {
    /// The zone or token sent is not acceptable.
    #[error("invalid Cloudflare settings")]
    Invalid,
    /// Records the server created exist but no token is saved to remove them.
    #[error("Cloudflare token not saved")]
    NotConfigured,
    /// Cloudflare or Brevo refused or could not be reached.
    #[error("{0}")]
    Provider(String),
    /// The store or the keys failed.
    #[error("internal error")]
    Internal,
}

/// Test doubles' addresses for the two APIs; `None` is the real API.
#[derive(Debug, Clone, Default)]
pub struct ApiAddresses {
    /// Cloudflare's API base.
    pub cloudflare: Option<String>,
    /// Brevo's API base.
    pub brevo: Option<String>,
}

/// The dashboard's automatic DNS work.
#[derive(Debug, Clone)]
pub struct DnsSetup {
    store: Arc<Mutex<Store>>,
    keys: Arc<SecretKeys>,
    relay: RelayDesk,
    https: HttpsClient,
    mail_host: String,
    apis: ApiAddresses,
}

/// The parts a `DnsSetup` is made of.
#[derive(Debug, Clone)]
pub struct SetupParts {
    /// The shared store.
    pub store: Arc<Mutex<Store>>,
    /// The sealing keys.
    pub keys: Arc<SecretKeys>,
    /// Where the Brevo API key is saved.
    pub relay: RelayDesk,
    /// The client for both APIs.
    pub https: HttpsClient,
    /// The mail host every MX names.
    pub mail_host: String,
}

impl DnsSetup {
    /// Setup work over `parts`, against the real APIs.
    #[must_use]
    pub fn new(parts: SetupParts) -> Self {
        Self {
            store: parts.store,
            keys: parts.keys,
            relay: parts.relay,
            https: parts.https,
            mail_host: parts.mail_host,
            apis: ApiAddresses::default(),
        }
    }

    /// The same work against test doubles.
    #[must_use]
    pub fn with_apis(mut self, apis: ApiAddresses) -> Self {
        self.apis = apis;
        self
    }

    /// What the Domains page shows: the zone, and whether a token and a Brevo API key are saved
    /// (never either secret).
    pub fn status(&self) -> Result<Value, SetupError> {
        let saved = self
            .lock()?
            .dns_provider()
            .map_err(|_| SetupError::Internal)?;
        let brevo_key_saved = self
            .relay
            .brevo_api_key()
            .map_err(|_| SetupError::Internal)?
            .is_some();
        Ok(json!({
            "configured": saved.is_some(),
            "brevo_key_saved": brevo_key_saved,
            "zone_id": saved.as_ref().map(|provider| provider.zone_id.clone()),
            "revision": saved.map_or(0, |provider| provider.revision),
        }))
    }

    /// Saves the zone and token, sealed.
    pub fn save(&self, zone_id: &str, token: &Secret<String>, now: i64) -> Result<(), SetupError> {
        let token = token.expose().trim();
        let usable = |byte: u8| byte.is_ascii_alphanumeric() || b"-_".contains(&byte);
        if !is_cloudflare_id(zone_id)
            || token.is_empty()
            || token.len() > MAX_TOKEN_LENGTH
            || !token.bytes().all(usable)
        {
            return Err(SetupError::Invalid);
        }
        let sealed = self
            .keys
            .seal(token.as_bytes(), TOKEN_PURPOSE)
            .map_err(|_| SetupError::Internal)?;
        self.lock()?
            .save_dns_provider((zone_id, &sealed), now)
            .map(drop)
            .map_err(|_| SetupError::Internal)
    }

    /// Publishes `domain`'s records and starts its Brevo authentication; the outcome is kept as
    /// the domain's setup state. Without a saved token the domain stays `manual`.
    pub async fn publish(&self, domain: &str, now: i64) {
        let outcome = self.try_publish(domain, now).await;
        let state = match &outcome {
            // Done without Brevo: the domain still has to be authenticated there by hand.
            Ok(DomainSetup::Done) if matches!(self.brevo(), Ok(None)) => {
                (DomainSetup::Done, NO_BREVO_KEY.to_owned())
            }
            Ok(state) => (*state, String::new()),
            Err(error) => (DomainSetup::Failed, error.to_string()),
        };
        if let Err(error) = self.set_state(domain, (state.0, &state.1)) {
            tracing::warn!(component = "dns_setup", domain, %error, "recording the setup failed");
        }
    }

    async fn try_publish(&self, domain: &str, now: i64) -> Result<DomainSetup, SetupError> {
        let Some(cloudflare) = self.cloudflare()? else {
            return Ok(DomainSetup::Manual);
        };
        self.set_state(domain, (DomainSetup::Publishing, ""))?;
        let mut wanted = vec![
            NewRecord {
                kind: "MX".to_owned(),
                name: domain.to_owned(),
                content: self.mail_host.clone(),
                priority: Some(MX_PRIORITY),
            },
            NewRecord {
                kind: "TXT".to_owned(),
                name: domain.to_owned(),
                content: SPF.to_owned(),
                priority: None,
            },
        ];
        let brevo = self.brevo()?;
        if let Some(brevo) = &brevo {
            let added = brevo.add(domain).await.map_err(provider)?;
            wanted.extend(added.records.into_iter().map(|record| NewRecord {
                kind: record.kind,
                name: record.name,
                content: record.content,
                priority: None,
            }));
        }
        for record in &wanted {
            self.ensure(&cloudflare, domain, record).await?;
        }
        match brevo {
            None => Ok(DomainSetup::Done),
            Some(_) => self.authenticate(domain, now).await,
        }
    }

    /// Creates `record` unless the same one is there; a different record of the same kind
    /// in its place (another MX, another SPF policy) is left alone and stops the setup.
    async fn ensure(
        &self,
        cloudflare: &CloudflareDns,
        domain: &str,
        record: &NewRecord,
    ) -> Result<(), SetupError> {
        let existing = cloudflare.records(&record.name).await.map_err(provider)?;
        let same = |kind: &str, content: &str| {
            kind == record.kind && unquoted(content) == unquoted(&record.content)
        };
        if existing
            .iter()
            .any(|found| same(&found.kind, &found.content))
        {
            return Ok(());
        }
        let clashes = existing.iter().any(|found| {
            found.kind == record.kind
                && (record.kind != "TXT" || is_spf(&found.content) && is_spf(&record.content))
        });
        if clashes {
            return Err(SetupError::Provider(format!(
                "A different {} record already exists for {}",
                record.kind, record.name
            )));
        }
        let id = cloudflare.create(record).await.map_err(provider)?;
        let created = CreatedRecord {
            domain: domain.to_owned(),
            record_id: id,
            kind: record.kind.clone(),
            name: record.name.clone(),
            content: record.content.clone(),
        };
        self.lock()?
            .add_created_record(&created)
            .map_err(|_| SetupError::Internal)
    }

    /// Asks Brevo to authenticate `domain`: `done` once it does, `authenticating` while the
    /// records are not visible yet (the background retry asks again), `failed` after a day.
    async fn authenticate(&self, domain: &str, now: i64) -> Result<DomainSetup, SetupError> {
        let Some(brevo) = self.brevo()? else {
            return Ok(DomainSetup::Done);
        };
        if brevo.authenticate(domain).await.map_err(provider)? {
            return Ok(DomainSetup::Done);
        }
        let added = self
            .lock()?
            .domain(domain)
            .map_err(|_| SetupError::Internal)?
            .map_or(now, |row| row.created);
        if now - added > AUTHENTICATION_WINDOW_SECONDS {
            return Err(SetupError::Provider(
                "Brevo has not seen the records after a day".to_owned(),
            ));
        }
        Ok(DomainSetup::Authenticating)
    }

    /// Asks again for every domain still waiting for Brevo; one interrupted while publishing
    /// is published again (creating records is idempotent).
    pub async fn retry_waiting(&self, now: i64) {
        let waiting: Vec<(String, String)> = match self
            .lock()
            .and_then(|store| store.domains().map_err(|_| SetupError::Internal))
        {
            Ok(domains) => domains
                .into_iter()
                .map(|domain| (domain.name, domain.setup))
                .collect(),
            Err(error) => {
                tracing::warn!(component = "dns_setup", %error, "listing domains failed");
                return;
            }
        };
        for (domain, setup) in waiting {
            match setup.as_str() {
                "publishing" => self.publish(&domain, now).await,
                "authenticating" => {
                    let state = match self.authenticate(&domain, now).await {
                        Ok(state) => (state, String::new()),
                        Err(error) => (DomainSetup::Failed, error.to_string()),
                    };
                    if let Err(error) = self.set_state(&domain, (state.0, &state.1)) {
                        tracing::warn!(component = "dns_setup", domain, %error, "recording the setup failed");
                    }
                }
                _ => {}
            }
        }
    }

    /// Removes the records the server created for `domain` and the domain in Brevo; called
    /// before the domain itself is removed.
    pub async fn unpublish(&self, domain: &str) -> Result<(), SetupError> {
        let created = self
            .lock()?
            .created_records(domain)
            .map_err(|_| SetupError::Internal)?;
        if !created.is_empty() {
            let cloudflare = self.cloudflare()?.ok_or(SetupError::NotConfigured)?;
            for record in created {
                cloudflare
                    .delete(&record.record_id)
                    .await
                    .map_err(provider)?;
                self.lock()?
                    .forget_created_record(domain, &record.record_id)
                    .map_err(|_| SetupError::Internal)?;
            }
        }
        if let Some(brevo) = self.brevo()? {
            brevo.delete(domain).await.map_err(provider)?;
        }
        Ok(())
    }

    pub(crate) fn cloudflare(&self) -> Result<Option<CloudflareDns>, SetupError> {
        let Some(saved) = self
            .lock()?
            .dns_provider()
            .map_err(|_| SetupError::Internal)?
        else {
            return Ok(None);
        };
        let bytes = self
            .keys
            .open(&saved.token, TOKEN_PURPOSE)
            .map_err(|_| SetupError::Internal)?;
        let token = String::from_utf8(bytes).map_err(|_| SetupError::Internal)?;
        let client = CloudflareDns::new(self.https.clone(), &saved.zone_id, Secret::new(token));
        Ok(Some(match &self.apis.cloudflare {
            Some(api) => client.with_api(api),
            None => client,
        }))
    }

    fn brevo(&self) -> Result<Option<BrevoDomains>, SetupError> {
        let key = self
            .relay
            .brevo_api_key()
            .map_err(|_| SetupError::Internal)?;
        Ok(key.map(|key| {
            let client = BrevoDomains::new(self.https.clone(), key);
            match &self.apis.brevo {
                Some(api) => client.with_api(api),
                None => client,
            }
        }))
    }

    fn set_state(
        &self,
        domain: &str,
        (state, error): (DomainSetup, &str),
    ) -> Result<(), SetupError> {
        self.lock()?
            .set_domain_setup(domain, (state, error))
            .map_err(|_| SetupError::Internal)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Store>, SetupError> {
        self.store.lock().map_err(|_| SetupError::Internal)
    }
}

/// The saved Cloudflare zone and token, opened (R9 10.1: the boot update and certificates use
/// the same sealed token as the subdomain records).
pub fn read_provider(
    store: &Store,
    keys: &SecretKeys,
) -> Result<Option<(String, Secret<String>)>, SetupError> {
    let Some(saved) = store.dns_provider().map_err(|_| SetupError::Internal)? else {
        return Ok(None);
    };
    let bytes = keys
        .open(&saved.token, TOKEN_PURPOSE)
        .map_err(|_| SetupError::Internal)?;
    let token = String::from_utf8(bytes).map_err(|_| SetupError::Internal)?;
    Ok(Some((saved.zone_id, Secret::new(token))))
}

/// Saves a zone and token (sealed) without the checks of the dashboard path; for importing a
/// token an older configuration file held.
pub fn import_provider(
    store: &mut Store,
    keys: &SecretKeys,
    (zone_id, token): (&str, &Secret<String>),
    now: i64,
) -> Result<(), SetupError> {
    if !is_cloudflare_id(zone_id) {
        return Err(SetupError::Invalid);
    }
    let sealed = keys
        .seal(token.expose().as_bytes(), TOKEN_PURPOSE)
        .map_err(|_| SetupError::Internal)?;
    store
        .save_dns_provider((zone_id, &sealed), now)
        .map(drop)
        .map_err(|_| SetupError::Internal)
}

/// Retries domains waiting for Brevo every minute until `shutdown` completes.
pub async fn retry_setups(setup: DnsSetup, shutdown: impl std::future::Future<Output = ()>) {
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            () = &mut shutdown => return,
            () = tokio::time::sleep(RETRY_EVERY) => {}
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
            .unwrap_or_default();
        tokio::select! {
            () = &mut shutdown => return,
            () = setup.retry_waiting(now) => {}
        }
    }
}

fn provider(error: impl std::fmt::Display) -> SetupError {
    SetupError::Provider(error.to_string())
}

/// TXT values compare without the quotes Cloudflare may keep around them.
fn unquoted(value: &str) -> &str {
    value.trim().trim_matches('"')
}

fn is_spf(value: &str) -> bool {
    unquoted(value).starts_with("v=spf1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn txt_values_compare_without_quotes_and_spf_is_recognised() {
        assert_eq!(unquoted("\"v=spf1 ~all\""), "v=spf1 ~all");
        assert!(is_spf("\"v=spf1 include:spf.brevo.com ~all\""));
        assert!(!is_spf("brevo-code:abc"));
    }
}
