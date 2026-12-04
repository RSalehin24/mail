//! The Setup checklist (R9 10.2, 11-PRODUCT section 3a): after the setup form, the owner signs
//! in on the server's IP address and works through these steps. Most of them are existing
//! settings screens; the actions here are the ones only setup needs: point both names at the
//! server, issue the certificate, publish the primary domain's records, save backups, and
//! finish, which turns off IP access (the server restarts to apply it).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use mailadmin_core::Secret;
use mailadmin_net::{
    AcmeClient, AcmeDirectory, CERTIFICATE_DIRECTORY, CHAIN_FILE, ExternalAddress, HttpsClient,
    NewRecord, TlsSource, save_issued,
};
use mailadmin_store::{BackupSettings, SiteSettings, Store};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::SecretKeys;
use crate::backup_secrets::{BackupSecrets, seal_backup_secrets};
use crate::dns_setup::DnsSetup;
use crate::relay_desk::RelayDesk;

const DMARC: &str = "v=DMARC1; p=quarantine";
const MAX_PREFIX_LENGTH: usize = 64;

/// Why a setup step could not be done.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SiteSetupError {
    /// A step it needs is not done yet (the message names it).
    #[error("{0}")]
    NotReady(&'static str),
    /// A value sent is not acceptable.
    #[error("invalid {0}")]
    Invalid(&'static str),
    /// Cloudflare, Let's Encrypt or the address lookup failed.
    #[error("{0}")]
    Provider(String),
    /// The store or keys failed.
    #[error("internal error")]
    Internal,
}

/// The parts the checklist works with.
#[derive(Clone)]
pub struct SiteSetupParts {
    /// The shared store.
    pub store: Arc<Mutex<Store>>,
    /// The sealing keys.
    pub keys: Arc<SecretKeys>,
    /// Cloudflare access and the domain records.
    pub dns: DnsSetup,
    /// The saved relay.
    pub relay: RelayDesk,
    /// The certificate being served.
    pub tls: Arc<TlsSource>,
    /// Where `tls/` lives.
    pub data_directory: PathBuf,
    /// For Let's Encrypt.
    pub https: HttpsClient,
    /// The server's public address.
    pub address: Arc<dyn ExternalAddress>,
    /// Set once setup is finished: the server restarts to answer by its names only.
    pub restart: watch::Sender<bool>,
}

/// The Setup checklist's work.
#[derive(Clone)]
pub struct SiteSetup {
    parts: SiteSetupParts,
}

impl std::fmt::Debug for SiteSetup {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SiteSetup")
    }
}

/// A backup bucket as the form sends it.
pub struct BackupForm {
    /// The S3 endpoint host.
    pub endpoint: String,
    /// The bucket.
    pub bucket: String,
    /// The folder in the bucket.
    pub prefix: String,
    /// The password and R2 key.
    pub secrets: BackupSecrets,
}

impl SiteSetup {
    /// The checklist over `parts`.
    #[must_use]
    pub fn new(parts: SiteSetupParts) -> Self {
        Self { parts }
    }

    /// Every step and whether it is done.
    pub fn checklist(&self) -> Result<Value, SiteSetupError> {
        let site = self.site()?;
        let store = self.lock()?;
        let cloudflare = store.dns_provider().map_err(internal)?.is_some();
        let primary_active = store
            .domain(&site.primary_domain)
            .map_err(internal)?
            .is_some_and(|domain| domain.state == "active");
        let backups = store.backup_settings().map_err(internal)?.is_some();
        drop(store);
        Ok(json!({
            "mail_host": site.mail_host,
            "admin_host": site.admin_host,
            "steps": {
                "cloudflare": cloudflare,
                "names": site.dns_update,
                "certificate": self.has_certificate(),
                "records": primary_active,
                "relay": self.parts.relay.view().is_ok(),
                "backups": backups,
                "finished": site.finished,
            },
        }))
    }

    /// Creates or updates the A records of both names to the server's address, and keeps them
    /// updated at every start.
    pub async fn point_names(&self, now: i64) -> Result<(), SiteSetupError> {
        let site = self.site()?;
        let cloudflare = self.cloudflare()?;
        let address = self
            .parts
            .address
            .current()
            .await
            .map_err(provider)?
            .to_string();
        for name in [&site.mail_host, &site.admin_host] {
            let found = cloudflare.a_records(name).await.map_err(provider)?;
            match found.as_slice() {
                [] => {
                    let record = NewRecord {
                        kind: "A".to_owned(),
                        name: name.clone(),
                        content: address.clone(),
                        priority: None,
                    };
                    cloudflare.create(&record).await.map_err(provider)?;
                }
                [record] if record.content != address => {
                    cloudflare.set_a(record, &address).await.map_err(provider)?;
                }
                [_] => {}
                _ => {
                    return Err(SiteSetupError::Provider(format!(
                        "{name} has several A records"
                    )));
                }
            }
        }
        self.save_site(
            SiteSettings {
                dns_update: true,
                ..site
            },
            now,
        )
    }

    /// Issues one certificate for both names, keeps it and serves it at once; renewals follow.
    pub async fn issue_certificate(&self, now: i64) -> Result<(), SiteSetupError> {
        let site = self.site()?;
        let cloudflare = self.cloudflare()?;
        let directory = self.parts.data_directory.join(CERTIFICATE_DIRECTORY);
        let client = AcmeClient::new(
            self.parts.https.clone(),
            AcmeDirectory::Production,
            &directory,
        );
        let issued = client
            .issue(
                &[site.mail_host.clone(), site.admin_host.clone()],
                &cloudflare,
            )
            .await
            .map_err(provider)?;
        save_issued(&directory, &issued).map_err(provider)?;
        self.parts
            .tls
            .replace(
                issued.chain_pem.as_bytes(),
                issued.key_pem.expose().as_bytes(),
            )
            .map_err(provider)?;
        self.save_site(
            SiteSettings {
                acme_directory: "production".to_owned(),
                ..site
            },
            now,
        )
    }

    /// The primary domain's MX, SPF and Brevo records (as for subdomains), and a DMARC policy
    /// if the domain has none.
    pub async fn publish_records(&self, now: i64) -> Result<(), SiteSetupError> {
        let site = self.site()?;
        let cloudflare = self.cloudflare()?;
        let dmarc = format!("_dmarc.{}", site.primary_domain);
        let found = cloudflare.records(&dmarc).await.map_err(provider)?;
        if !found
            .iter()
            .any(|record| record.kind == "TXT" && record.content.contains("v=DMARC1"))
        {
            let record = NewRecord {
                kind: "TXT".to_owned(),
                name: dmarc,
                content: DMARC.to_owned(),
                priority: None,
            };
            cloudflare.create(&record).await.map_err(provider)?;
        }
        self.parts.dns.publish(&site.primary_domain, now).await;
        let setup = self
            .lock()?
            .domain(&site.primary_domain)
            .map_err(internal)?
            .map(|domain| (domain.setup, domain.setup_error));
        match setup {
            Some((state, error)) if state == "failed" => Err(SiteSetupError::Provider(error)),
            _ => Ok(()),
        }
    }

    /// Saves the backup bucket with its secrets sealed; backups start at the next start.
    pub fn save_backup(&self, form: &BackupForm, now: i64) -> Result<(), SiteSetupError> {
        let host_like = |value: &str| {
            !value.is_empty()
                && value.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || b".-".contains(&byte)
                })
        };
        if !host_like(&form.endpoint) {
            return Err(SiteSetupError::Invalid("endpoint"));
        }
        if !(3..=63).contains(&form.bucket.len()) || !host_like(&form.bucket) {
            return Err(SiteSetupError::Invalid("bucket"));
        }
        if !is_backup_prefix(&form.prefix) {
            return Err(SiteSetupError::Invalid("prefix"));
        }
        let secrets = &form.secrets;
        if [&secrets.password, &secrets.key_id, &secrets.secret]
            .iter()
            .any(|secret| secret.expose().trim().is_empty())
        {
            return Err(SiteSetupError::Invalid("backup password or key"));
        }
        let sealed =
            seal_backup_secrets(&self.parts.keys, secrets).map_err(|_| SiteSetupError::Internal)?;
        let settings = BackupSettings {
            endpoint: form.endpoint.clone(),
            bucket: form.bucket.clone(),
            region: "auto".to_owned(),
            prefix: form.prefix.clone(),
            sealed_secrets: sealed,
        };
        self.lock()?
            .save_backup_settings(&settings, now)
            .map(drop)
            .map_err(internal)
    }

    /// Where backups go (never the secrets), or that none is set.
    pub fn backup_status(&self) -> Result<Value, SiteSetupError> {
        Ok(match self.lock()?.backup_settings().map_err(internal)? {
            Some(saved) => json!({ "configured": true, "endpoint": saved.endpoint,
                                   "bucket": saved.bucket, "prefix": saved.prefix }),
            None => json!({ "configured": false }),
        })
    }

    /// Ends setup: refused until both names point here and a real certificate is served (or
    /// the owner could no longer reach the dashboard); then the server restarts by name only.
    pub fn finish(&self, now: i64) -> Result<(), SiteSetupError> {
        let site = self.site()?;
        if !site.dns_update {
            return Err(SiteSetupError::NotReady(
                "point the names at this server first",
            ));
        }
        if !self.has_certificate() {
            return Err(SiteSetupError::NotReady("issue the certificate first"));
        }
        self.save_site(
            SiteSettings {
                finished: true,
                ..site
            },
            now,
        )?;
        self.parts.restart.send_replace(true);
        Ok(())
    }

    fn has_certificate(&self) -> bool {
        self.parts
            .data_directory
            .join(CERTIFICATE_DIRECTORY)
            .join(CHAIN_FILE)
            .is_file()
    }

    fn cloudflare(&self) -> Result<mailadmin_net::CloudflareDns, SiteSetupError> {
        self.parts
            .dns
            .cloudflare()
            .map_err(|_| SiteSetupError::Internal)?
            .ok_or(SiteSetupError::NotReady("connect Cloudflare first"))
    }

    fn site(&self) -> Result<SiteSettings, SiteSetupError> {
        self.lock()?
            .site_settings()
            .map_err(internal)?
            .ok_or(SiteSetupError::Internal)
    }

    fn save_site(&self, site: SiteSettings, now: i64) -> Result<(), SiteSetupError> {
        self.lock()?
            .save_site_settings(&site, now)
            .map(drop)
            .map_err(internal)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Store>, SiteSetupError> {
        self.parts
            .store
            .lock()
            .map_err(|_| SiteSetupError::Internal)
    }
}

fn internal(_: mailadmin_store::StoreError) -> SiteSetupError {
    SiteSetupError::Internal
}

fn provider(error: impl std::fmt::Display) -> SiteSetupError {
    SiteSetupError::Provider(error.to_string())
}

/// A backup folder: empty, or folders of lower-case letters, digits and `-`, each ending in
/// `/` (never `..`, a leading `/` or an empty folder). The configuration file uses it too.
#[must_use]
pub fn is_backup_prefix(prefix: &str) -> bool {
    prefix.is_empty()
        || (prefix.len() <= MAX_PREFIX_LENGTH
            && prefix.strip_suffix('/').is_some_and(|folders| {
                folders.split('/').all(|part| {
                    !part.is_empty()
                        && part.bytes().all(|byte| {
                            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                        })
                })
            }))
}

/// The backup secrets from the form's strings.
#[must_use]
pub fn backup_secrets(password: String, key_id: String, secret: String) -> BackupSecrets {
    BackupSecrets {
        password: Secret::new(password),
        key_id: Secret::new(key_id),
        secret: Secret::new(secret),
    }
}
