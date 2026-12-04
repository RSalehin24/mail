//! Automatic DNS for subdomains (7.15, D-231, D-232): the Cloudflare zone with its DNS-edit
//! token (sealed by the caller; the store never sees it in clear), the records the server
//! created for each domain, and each domain's setup progress.

use rusqlite::{OptionalExtension, Row, params};

use crate::admin::audit;
use crate::{Store, StoreError};

/// The saved Cloudflare zone, its token still sealed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedDnsProvider {
    /// Cloudflare's zone identifier.
    pub zone_id: String,
    /// The DNS-edit token, sealed.
    pub token: String,
    /// Raised by every save.
    pub revision: i64,
}

/// One DNS record the server created in Cloudflare for a domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedRecord {
    /// The domain it was created for.
    pub domain: String,
    /// Cloudflare's record identifier.
    pub record_id: String,
    /// `MX`, `TXT` or `CNAME`.
    pub kind: String,
    /// The full record name.
    pub name: String,
    /// The record's value.
    pub content: String,
}

/// How far a domain's automatic setup has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomainSetup {
    /// Nothing automatic: no Cloudflare token was saved when it was added.
    Manual,
    /// Creating its records.
    Publishing,
    /// Records published; waiting for Brevo to see them.
    Authenticating,
    /// Records published and the domain authenticated in Brevo.
    Done,
    /// Stopped; `setup_error` says why.
    Failed,
}

impl DomainSetup {
    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Publishing => "publishing",
            Self::Authenticating => "authenticating",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

impl Store {
    /// The saved Cloudflare zone, if any.
    pub fn dns_provider(&self) -> Result<Option<SavedDnsProvider>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT zone_id, token, revision FROM dns_provider WHERE id = 1",
                [],
                |row| {
                    Ok(SavedDnsProvider {
                        zone_id: row.get(0)?,
                        token: row.get(1)?,
                        revision: row.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    /// Saves the zone and its sealed token; returns the new revision.
    pub fn save_dns_provider(
        &mut self,
        (zone_id, sealed_token): (&str, &str),
        now: i64,
    ) -> Result<i64, StoreError> {
        let transaction = self.immediate()?;
        let revision: i64 = transaction.query_row(
            "SELECT coalesce(max(revision), 0) + 1 FROM dns_provider",
            [],
            |row| row.get(0),
        )?;
        transaction.execute(
            "INSERT INTO dns_provider (id, zone_id, token, revision) VALUES (1, ?1, ?2, ?3)
             ON CONFLICT (id) DO UPDATE SET zone_id = ?1, token = ?2, revision = ?3",
            params![zone_id, sealed_token, revision],
        )?;
        audit(&transaction, now, ("dns-provider-save", "complete"))?;
        transaction.commit()?;
        Ok(revision)
    }

    /// Remembers a record created for `record.domain`.
    pub fn add_created_record(&mut self, record: &CreatedRecord) -> Result<(), StoreError> {
        self.connection.execute(
            "INSERT INTO domain_dns_records (domain, record_id, kind, name, content)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (domain, record_id) DO NOTHING",
            params![
                record.domain,
                record.record_id,
                record.kind,
                record.name,
                record.content
            ],
        )?;
        Ok(())
    }

    /// The records created for `domain`, oldest first.
    pub fn created_records(&self, domain: &str) -> Result<Vec<CreatedRecord>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT domain, record_id, kind, name, content FROM domain_dns_records
             WHERE domain = ?1 ORDER BY rowid",
        )?;
        let rows = statement.query_map([domain], record_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Forgets a record once it is gone from Cloudflare.
    pub fn forget_created_record(
        &mut self,
        domain: &str,
        record_id: &str,
    ) -> Result<(), StoreError> {
        self.connection.execute(
            "DELETE FROM domain_dns_records WHERE domain = ?1 AND record_id = ?2",
            params![domain, record_id],
        )?;
        Ok(())
    }

    /// Records how far the automatic setup of `domain` has come.
    pub fn set_domain_setup(
        &mut self,
        domain: &str,
        (state, error): (DomainSetup, &str),
    ) -> Result<(), StoreError> {
        let changed = self.connection.execute(
            "UPDATE domains SET setup = ?2, setup_error = ?3 WHERE name = ?1",
            params![domain, state.as_str(), error],
        )?;
        if changed == 0 {
            Err(StoreError::NotFound)
        } else {
            Ok(())
        }
    }
}

fn record_from(row: &Row<'_>) -> rusqlite::Result<CreatedRecord> {
    Ok(CreatedRecord {
        domain: row.get(0)?,
        record_id: row.get(1)?,
        kind: row.get(2)?,
        name: row.get(3)?,
        content: row.get(4)?,
    })
}
