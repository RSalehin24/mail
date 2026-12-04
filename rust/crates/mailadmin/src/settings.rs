//! The settings a running server uses (R9 10.1, D-239): read from the database; on the first
//! start of an install made before R9 they are imported once from `config.toml` and
//! `secrets.toml` (secrets sealed), so an existing server moves over by itself. Without the
//! sealing keys nothing secret can be stored, so the files are used as they are.

use std::error::Error;

use mailadmin_core::{Address, Secret};
use mailadmin_net::AcmeDirectory;
use mailadmin_store::{BackupSettings, SiteSettings, Store};
use mailadmin_web::SecretKeys;
use mailadmin_web::dns_setup::{import_provider, read_provider};
use serde::{Deserialize, Serialize};

use crate::config::{Backup, Config};
use crate::secrets::Secrets;

/// A Cloudflare zone with its DNS-edit token.
pub type Cloudflare = (String, Secret<String>);

const MISSING_TOKEN: &str = "[dns_update] or [acme] needs cloudflare_dns_token in the secrets file";
const MISSING_BACKUP: &str =
    "[backup] needs backup_password, r2_access_key_id and r2_secret_access_key";

const BACKUP_PURPOSE: &str = "backup-settings";
const ADMIN_PREFIX: &str = "admin.";

/// Who the server is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    /// The primary mail domain.
    pub primary_domain: String,
    /// MX, IMAP, SMTP and (later) webmail host.
    pub mail_host: String,
    /// The dashboard's host (served from 10.3 on; the dashboard stays on `mail_host` until then).
    pub admin_host: String,
    /// The postmaster mailbox.
    pub postmaster: Address,
    /// The address the owner signs in with, once set.
    pub owner: Option<Address>,
}

/// The backup password and the R2 key.
#[derive(Debug)]
pub struct BackupSecrets {
    /// Derives the backup keys.
    pub password: Secret<String>,
    /// The R2 access key id.
    pub key_id: Secret<String>,
    /// The R2 secret access key.
    pub secret: Secret<String>,
}

/// The backup secrets as sealed: plain only inside the sealed bytes.
#[derive(Serialize, Deserialize)]
struct SealedBackup {
    password: String,
    key_id: String,
    secret: String,
}

/// Everything the server needs beyond the listeners.
#[derive(Debug)]
pub struct Settings {
    /// Who the server is.
    pub site: Site,
    /// The Cloudflare zone and DNS-edit token.
    pub cloudflare: Option<Cloudflare>,
    /// Keep the mail host's A record on the VM's address.
    pub dns_update: bool,
    /// Certificates by ACME.
    pub acme: Option<AcmeDirectory>,
    /// The backup bucket and its secrets.
    pub backup: Option<(Backup, BackupSecrets)>,
    /// Setup is finished: the server answers only by its names.
    pub finished: bool,
}

impl Settings {
    /// The settings in the database, imported from `config` and `secrets` the first time;
    /// `None` while the server has not been set up (no site in either).
    pub fn resolve(
        store: &mut Store,
        keys: Option<&SecretKeys>,
        (config, secrets): (&Config, &Secrets),
        now: i64,
    ) -> Result<Option<Self>, Box<dyn Error>> {
        // A part the file turns on without its secret stops the start, as before R9.
        require_secrets(config, secrets)?;
        let site = match (store.site_settings()?, site_from_config(config)) {
            (Some(saved), _) => site_from(&saved)?,
            (None, Some(imported)) => {
                store.save_site_settings(&imported, now)?;
                site_from(&imported)?
            }
            (None, None) => return Ok(None),
        };
        let saved = store.site_settings()?.ok_or("site settings vanished")?;
        let Some(keys) = keys else {
            return Self::from_files(site, &saved, (config, secrets))
                .complete()
                .map(Some);
        };
        let cloudflare = match read_provider(store, keys)? {
            Some(provider) => Some(provider),
            None => import_cloudflare(store, keys, (config, secrets), now)?,
        };
        let backup = match store.backup_settings()? {
            Some(saved) => Some(open_backup(&saved, keys)?),
            None => import_backup(store, keys, (config, secrets), now)?,
        };
        Self {
            site,
            cloudflare,
            dns_update: saved.dns_update,
            acme: acme_from(&saved.acme_directory)?,
            backup,
            finished: saved.finished,
        }
        .complete()
        .map(Some)
    }

    /// The IP update and certificates need the Cloudflare token: without it the server does
    /// not start, rather than quietly doing without.
    fn complete(self) -> Result<Self, Box<dyn Error>> {
        if self.cloudflare.is_none() && (self.dns_update || self.acme.is_some()) {
            return Err(MISSING_TOKEN.into());
        }
        Ok(self)
    }

    /// Without the sealing keys: secrets straight from the files.
    fn from_files(
        site: Site,
        saved: &SiteSettings,
        (config, secrets): (&Config, &Secrets),
    ) -> Self {
        Self {
            site,
            cloudflare: cloudflare_from_files(config, secrets),
            dns_update: saved.dns_update,
            acme: acme_from(&saved.acme_directory).ok().flatten(),
            backup: backup_from_files(config, secrets),
            finished: saved.finished,
        }
    }
}

/// What the file turns on must come with its secrets.
fn require_secrets(config: &Config, secrets: &Secrets) -> Result<(), Box<dyn Error>> {
    if (config.dns_update.is_some() || config.acme.is_some())
        && secrets.cloudflare_dns_token.is_none()
    {
        return Err(MISSING_TOKEN.into());
    }
    let backup_keys = [
        &secrets.backup_password,
        &secrets.r2_access_key_id,
        &secrets.r2_secret_access_key,
    ];
    if config.backup.is_some() && backup_keys.iter().any(|key| key.is_none()) {
        return Err(MISSING_BACKUP.into());
    }
    Ok(())
}

fn site_from(saved: &SiteSettings) -> Result<Site, Box<dyn Error>> {
    let owner = (!saved.owner.is_empty())
        .then(|| Address::parse(&saved.owner))
        .transpose()?;
    Ok(Site {
        primary_domain: saved.primary_domain.clone(),
        mail_host: saved.mail_host.clone(),
        admin_host: saved.admin_host.clone(),
        postmaster: Address::parse(&saved.postmaster)?,
        owner,
    })
}

/// The site a file written before R9 names, if it names one.
fn site_from_config(config: &Config) -> Option<SiteSettings> {
    let site = config.site.as_ref()?;
    let acme_directory = match config.acme.as_ref().map(|acme| acme.directory) {
        None => "off",
        Some(AcmeDirectory::Staging) => "staging",
        Some(AcmeDirectory::Production) => "production",
    };
    Some(SiteSettings {
        primary_domain: site.primary_domain.clone(),
        mail_host: site.hostname.clone(),
        admin_host: format!("{ADMIN_PREFIX}{}", site.hostname),
        postmaster: site.postmaster.as_str().to_owned(),
        owner: config
            .web_owner
            .as_ref()
            .map(|owner| owner.as_str().to_owned())
            .unwrap_or_default(),
        acme_directory: acme_directory.to_owned(),
        dns_update: config.dns_update.is_some(),
        // A server set up from a file already answers by its names.
        finished: true,
    })
}

fn acme_from(directory: &str) -> Result<Option<AcmeDirectory>, Box<dyn Error>> {
    match directory {
        "off" => Ok(None),
        "staging" => Ok(Some(AcmeDirectory::Staging)),
        "production" => Ok(Some(AcmeDirectory::Production)),
        _ => Err("the saved certificate directory is unknown".into()),
    }
}

/// The zone the old file named (`[dns_update]` or `[acme]`) with its token.
fn cloudflare_from_files(config: &Config, secrets: &Secrets) -> Option<Cloudflare> {
    let zone = config
        .dns_update
        .as_ref()
        .map(|update| update.zone_id.clone())
        .or_else(|| config.acme.as_ref().map(|acme| acme.zone_id.clone()))?;
    Some((zone, secrets.cloudflare_dns_token.clone()?))
}

fn import_cloudflare(
    store: &mut Store,
    keys: &SecretKeys,
    files: (&Config, &Secrets),
    now: i64,
) -> Result<Option<Cloudflare>, Box<dyn Error>> {
    let Some((zone, token)) = cloudflare_from_files(files.0, files.1) else {
        return Ok(None);
    };
    import_provider(store, keys, (&zone, &token), now)?;
    Ok(Some((zone, token)))
}

fn backup_from_files(config: &Config, secrets: &Secrets) -> Option<(Backup, BackupSecrets)> {
    let backup = config.backup.clone()?;
    Some((
        backup,
        BackupSecrets {
            password: secrets.backup_password.clone()?,
            key_id: secrets.r2_access_key_id.clone()?,
            secret: secrets.r2_secret_access_key.clone()?,
        },
    ))
}

fn import_backup(
    store: &mut Store,
    keys: &SecretKeys,
    files: (&Config, &Secrets),
    now: i64,
) -> Result<Option<(Backup, BackupSecrets)>, Box<dyn Error>> {
    let Some((backup, backup_secrets)) = backup_from_files(files.0, files.1) else {
        return Ok(None);
    };
    let plain = SealedBackup {
        password: backup_secrets.password.expose().clone(),
        key_id: backup_secrets.key_id.expose().clone(),
        secret: backup_secrets.secret.expose().clone(),
    };
    let sealed = keys.seal(&serde_json::to_vec(&plain)?, BACKUP_PURPOSE)?;
    store.save_backup_settings(
        &BackupSettings {
            endpoint: backup.endpoint.clone(),
            bucket: backup.bucket.clone(),
            region: backup.region.clone(),
            prefix: backup.prefix.clone(),
            sealed_secrets: sealed,
        },
        now,
    )?;
    Ok(Some((backup, backup_secrets)))
}

fn open_backup(
    saved: &BackupSettings,
    keys: &SecretKeys,
) -> Result<(Backup, BackupSecrets), Box<dyn Error>> {
    let bytes = keys.open(&saved.sealed_secrets, BACKUP_PURPOSE)?;
    let plain: SealedBackup = serde_json::from_slice(&bytes)?;
    let backup_secrets = BackupSecrets {
        password: Secret::new(plain.password),
        key_id: Secret::new(plain.key_id),
        secret: Secret::new(plain.secret),
    };
    Ok((
        Backup {
            endpoint: saved.endpoint.clone(),
            bucket: saved.bucket.clone(),
            region: saved.region.clone(),
            prefix: saved.prefix.clone(),
        },
        backup_secrets,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZONE: &str = "0123456789abcdef0123456789abcdef";

    fn config(directory: &std::path::Path, with_parts: bool) -> Config {
        let parts = if with_parts {
            format!(
                "[tls]\ncertificate = \"/c\"\nkey = \"/k\"\n[dns_update]\nzone_id = \"{ZONE}\"\n\
                 [backup]\nendpoint = \"r2.example.com\"\nbucket = \"mail-backup\"\nprefix = \"native/\"\n\
                 [acme]\ndirectory = \"production\"\nzone_id = \"{ZONE}\"\n"
            )
        } else {
            String::new()
        };
        let text = format!(
            "hostname = \"mail.rsalehin24.me\"\nprimary_domain = \"rsalehin24.me\"\n\
             postmaster = \"mail@rsalehin24.me\"\ndata_directory = \"{}\"\n\
             [smtp]\nlisten = \"127.0.0.1:0\"\n{parts}",
            directory.display()
        );
        let path = directory.join("config.toml");
        std::fs::write(&path, text).expect("config");
        crate::config::load(&path).expect("parse")
    }

    fn secrets() -> Secrets {
        Secrets {
            cloudflare_dns_token: Some(Secret::new("cloudflare-token".to_owned())),
            backup_password: Some(Secret::new("backup password".to_owned())),
            r2_access_key_id: Some(Secret::new("key-id".to_owned())),
            r2_secret_access_key: Some(Secret::new("key-secret".to_owned())),
        }
    }

    #[test]
    fn the_first_start_imports_the_files_and_later_starts_read_the_database() {
        let directory = tempfile::tempdir().expect("directory");
        let mut store = Store::open(directory.path()).expect("store");
        let keys = SecretKeys::load_or_create(directory.path()).expect("keys");
        let first = Settings::resolve(
            &mut store,
            Some(&keys),
            (&config(directory.path(), true), &secrets()),
            1,
        )
        .expect("resolve")
        .expect("set up");
        assert_eq!(first.site.mail_host, "mail.rsalehin24.me");
        assert_eq!(first.site.admin_host, "admin.mail.rsalehin24.me");
        assert!(first.dns_update);
        assert_eq!(first.acme, Some(AcmeDirectory::Production));

        // The old sections and secrets are gone: everything still comes from the database.
        let later = Settings::resolve(
            &mut store,
            Some(&keys),
            (&config(directory.path(), false), &Secrets::default()),
            2,
        )
        .expect("resolve")
        .expect("set up");
        assert_eq!(later.site, first.site);
        let (zone, token) = later.cloudflare.expect("cloudflare");
        assert_eq!(
            (zone.as_str(), token.expose().as_str()),
            (ZONE, "cloudflare-token")
        );
        let (backup, backup_secrets) = later.backup.expect("backup");
        assert_eq!(backup.prefix, "native/");
        assert_eq!(backup_secrets.password.expose(), "backup password");
        assert_eq!(backup_secrets.secret.expose(), "key-secret");
        assert!(later.dns_update && later.acme == Some(AcmeDirectory::Production));

        // Stored sealed: the database holds none of the secrets in clear.
        let database =
            std::fs::read(directory.path().join(mailadmin_store::DATABASE_FILE)).expect("database");
        for secret in ["cloudflare-token", "backup password", "key-secret"] {
            assert!(
                !database
                    .windows(secret.len())
                    .any(|window| window == secret.as_bytes()),
                "{secret} in clear"
            );
        }
    }

    #[test]
    fn with_no_site_anywhere_the_server_is_not_set_up() {
        let directory = tempfile::tempdir().expect("directory");
        let mut store = Store::open(directory.path()).expect("store");
        let path = directory.path().join("config.toml");
        let text = format!(
            "data_directory = \"{}\"\n[smtp]\nlisten = \"127.0.0.1:0\"\n",
            directory.path().display()
        );
        std::fs::write(&path, text).expect("config");
        let config = crate::config::load(&path).expect("config");
        let resolved = Settings::resolve(&mut store, None, (&config, &Secrets::default()), 1)
            .expect("resolve");
        assert!(resolved.is_none());
        assert_eq!(store.site_settings().expect("read"), None);
    }

    #[test]
    fn a_part_turned_on_without_its_secret_stops_the_start() {
        let directory = tempfile::tempdir().expect("directory");
        let mut store = Store::open(directory.path()).expect("store");
        let keys = SecretKeys::load_or_create(directory.path()).expect("keys");
        let config = config(directory.path(), true);
        let no_token = Secrets {
            cloudflare_dns_token: None,
            ..secrets()
        };
        let error = Settings::resolve(&mut store, Some(&keys), (&config, &no_token), 1)
            .expect_err("refused");
        assert!(
            error.to_string().contains("needs cloudflare_dns_token"),
            "{error}"
        );
        let no_backup_key = Secrets {
            r2_secret_access_key: None,
            ..secrets()
        };
        let error = Settings::resolve(&mut store, Some(&keys), (&config, &no_backup_key), 1)
            .expect_err("refused");
        assert!(error.to_string().contains("[backup] needs"), "{error}");
    }

    #[test]
    fn without_sealing_keys_the_files_are_used_and_no_secret_is_stored() {
        let directory = tempfile::tempdir().expect("directory");
        let mut store = Store::open(directory.path()).expect("store");
        let settings = Settings::resolve(
            &mut store,
            None,
            (&config(directory.path(), true), &secrets()),
            1,
        )
        .expect("resolve")
        .expect("set up");
        assert!(settings.cloudflare.is_some() && settings.backup.is_some());
        assert_eq!(store.dns_provider().expect("read"), None);
        assert_eq!(store.backup_settings().expect("read"), None);
        assert!(
            store.site_settings().expect("read").is_some(),
            "the site holds no secret and is kept"
        );
    }
}
