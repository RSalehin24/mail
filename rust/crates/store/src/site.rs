//! The product's settings (R9 10.1, D-239): the site and the backup bucket. Secrets arrive
//! sealed; the store never sees them in clear.

use rusqlite::{OptionalExtension, params};

use crate::admin::audit;
use crate::{Store, StoreError};

/// Who the server is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteSettings {
    /// The primary mail domain, for example `rsalehin24.me`.
    pub primary_domain: String,
    /// MX, IMAP, SMTP and webmail host, for example `mail.rsalehin24.me`.
    pub mail_host: String,
    /// The dashboard's host, for example `admin.mail.rsalehin24.me`.
    pub admin_host: String,
    /// The postmaster mailbox.
    pub postmaster: String,
    /// The address the owner signs in to the dashboard with.
    pub owner: String,
    /// `off`, `staging` or `production`.
    pub acme_directory: String,
    /// Keep the host names' A records on the VM's address.
    pub dns_update: bool,
    /// Setup is finished: the server answers only by its names (R9 10.2).
    pub finished: bool,
}

/// Where backups go, with the password and R2 key sealed together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSettings {
    /// The S3 endpoint host.
    pub endpoint: String,
    /// The bucket.
    pub bucket: String,
    /// The signing region.
    pub region: String,
    /// The folder in the bucket.
    pub prefix: String,
    /// The backup password and the R2 key, sealed.
    pub sealed_secrets: String,
}

impl Store {
    /// The site settings, once set.
    pub fn site_settings(&self) -> Result<Option<SiteSettings>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT primary_domain, mail_host, admin_host, postmaster, owner, acme_directory,
                        dns_update, finished FROM site_settings WHERE id = 1",
                [],
                |row| {
                    Ok(SiteSettings {
                        primary_domain: row.get(0)?,
                        mail_host: row.get(1)?,
                        admin_host: row.get(2)?,
                        postmaster: row.get(3)?,
                        owner: row.get(4)?,
                        acme_directory: row.get(5)?,
                        dns_update: row.get(6)?,
                        finished: row.get(7)?,
                    })
                },
            )
            .optional()?)
    }

    /// Saves the site settings; returns the new revision.
    pub fn save_site_settings(&mut self, site: &SiteSettings, now: i64) -> Result<i64, StoreError> {
        let transaction = self.immediate()?;
        let revision: i64 = transaction.query_row(
            "SELECT coalesce(max(revision), 0) + 1 FROM site_settings",
            [],
            |row| row.get(0),
        )?;
        transaction.execute(
            "INSERT INTO site_settings (id, primary_domain, mail_host, admin_host, postmaster, owner,
                                        acme_directory, dns_update, revision, finished)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (id) DO UPDATE SET primary_domain = ?1, mail_host = ?2, admin_host = ?3,
                 postmaster = ?4, owner = ?5, acme_directory = ?6, dns_update = ?7, revision = ?8,
                 finished = ?9",
            params![
                site.primary_domain,
                site.mail_host,
                site.admin_host,
                site.postmaster,
                site.owner,
                site.acme_directory,
                site.dns_update,
                revision,
                site.finished
            ],
        )?;
        audit(&transaction, now, ("site-settings-save", "complete"))?;
        transaction.commit()?;
        Ok(revision)
    }

    /// The backup settings, once set.
    pub fn backup_settings(&self) -> Result<Option<BackupSettings>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT endpoint, bucket, region, prefix, sealed_secrets FROM backup_settings
                 WHERE id = 1",
                [],
                |row| {
                    Ok(BackupSettings {
                        endpoint: row.get(0)?,
                        bucket: row.get(1)?,
                        region: row.get(2)?,
                        prefix: row.get(3)?,
                        sealed_secrets: row.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    /// Saves the backup settings; returns the new revision.
    pub fn save_backup_settings(
        &mut self,
        backup: &BackupSettings,
        now: i64,
    ) -> Result<i64, StoreError> {
        let transaction = self.immediate()?;
        let revision: i64 = transaction.query_row(
            "SELECT coalesce(max(revision), 0) + 1 FROM backup_settings",
            [],
            |row| row.get(0),
        )?;
        transaction.execute(
            "INSERT INTO backup_settings (id, endpoint, bucket, region, prefix, sealed_secrets, revision)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (id) DO UPDATE SET endpoint = ?1, bucket = ?2, region = ?3, prefix = ?4,
                 sealed_secrets = ?5, revision = ?6",
            params![
                backup.endpoint,
                backup.bucket,
                backup.region,
                backup.prefix,
                backup.sealed_secrets,
                revision
            ],
        )?;
        audit(&transaction, now, ("backup-settings-save", "complete"))?;
        transaction.commit()?;
        Ok(revision)
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::{NOW, fixture};
    use crate::{BackupSettings, SiteSettings};

    #[test]
    fn site_and_backup_settings_are_saved_and_replaced() {
        let mut fixture = fixture();
        let store = &mut fixture.store;
        assert_eq!(store.site_settings().expect("read"), None);
        let mut site = SiteSettings {
            primary_domain: "rsalehin24.me".to_owned(),
            mail_host: "mail.rsalehin24.me".to_owned(),
            admin_host: "admin.mail.rsalehin24.me".to_owned(),
            postmaster: "mail@rsalehin24.me".to_owned(),
            owner: "owner@example.org".to_owned(),
            acme_directory: "production".to_owned(),
            dns_update: true,
            finished: false,
        };
        assert_eq!(store.save_site_settings(&site, NOW).expect("save"), 1);
        site.dns_update = false;
        assert_eq!(store.save_site_settings(&site, NOW).expect("save"), 2);
        assert_eq!(store.site_settings().expect("read"), Some(site.clone()));
        site.acme_directory = "sometimes".to_owned();
        assert!(
            store.save_site_settings(&site, NOW).is_err(),
            "unknown directory refused"
        );

        let backup = BackupSettings {
            endpoint: "r2.example.com".to_owned(),
            bucket: "mail-backup".to_owned(),
            region: "auto".to_owned(),
            prefix: "native/".to_owned(),
            sealed_secrets: "sealed".to_owned(),
        };
        store.save_backup_settings(&backup, NOW).expect("save");
        assert_eq!(store.backup_settings().expect("read"), Some(backup));
    }
}
