//! Domains as the dashboard manages them (7.7, 04-DOMAINS): the primary and its subdomains,
//! all receiving mail directly (D-200), with the last check results.

use rusqlite::{OptionalExtension, Row, params};

use crate::admin::audit;
use crate::{Store, StoreError};

/// One domain with how many mailboxes use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainRow {
    /// Lower-case name.
    pub name: String,
    /// The primary domain (exactly one).
    pub primary: bool,
    /// `pending` or `active`.
    pub state: String,
    /// Unix time it was added.
    pub created: i64,
    /// Unix time of the last check, if any.
    pub checked_at: Option<i64>,
    /// The last check results as JSON, if any.
    pub last_checks: Option<String>,
    /// Mailboxes on it.
    pub mailboxes: i64,
    /// Forwarding rules on it.
    pub rules: i64,
    /// Automatic DNS setup (7.15): `manual`, `publishing`, `authenticating`, `done` or `failed`.
    pub setup: String,
    /// Why the setup failed or waits, empty otherwise.
    pub setup_error: String,
}

const COLUMNS: &str =
    "d.name, d.is_primary, d.state, d.created, d.checked_at, d.last_checks, d.setup, d.setup_error,
     (SELECT count(*) FROM accounts a WHERE a.domain = d.name),
     (SELECT count(*) FROM forwarding_rules f WHERE f.address LIKE '%@' || d.name)";

impl Store {
    /// Every domain, the primary first.
    pub fn domains(&self) -> Result<Vec<DomainRow>, StoreError> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {COLUMNS} FROM domains d ORDER BY d.is_primary DESC, d.name"
        ))?;
        let rows = statement.query_map([], domain_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// One domain, if it exists.
    pub fn domain(&self, name: &str) -> Result<Option<DomainRow>, StoreError> {
        Ok(self
            .connection
            .query_row(
                &format!("SELECT {COLUMNS} FROM domains d WHERE d.name = ?1"),
                [name],
                domain_from,
            )
            .optional()?)
    }

    /// Adds a domain as `pending`; its checks decide when it becomes `active`.
    pub fn add_domain(&mut self, name: &str, now: i64) -> Result<(), StoreError> {
        let transaction = self.immediate()?;
        let added = transaction.execute(
            "INSERT INTO domains (name, is_primary, state, inbound, created)
             VALUES (?1, 0, 'pending', 'direct', ?2) ON CONFLICT (name) DO NOTHING",
            params![name, now],
        )?;
        if added == 0 {
            return Err(StoreError::DomainExists);
        }
        audit(&transaction, now, ("domain-add", "complete"))?;
        transaction.commit()?;
        Ok(())
    }

    /// Removes a domain no mailbox or rule uses; never the primary.
    pub fn remove_domain(&mut self, name: &str, now: i64) -> Result<(), StoreError> {
        let transaction = self.immediate()?;
        let found = transaction
            .query_row(
                &format!("SELECT {COLUMNS} FROM domains d WHERE d.name = ?1"),
                [name],
                domain_from,
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        if found.primary {
            return Err(StoreError::DomainPrimary);
        }
        if found.mailboxes > 0 || found.rules > 0 {
            return Err(StoreError::DomainInUse);
        }
        transaction.execute("DELETE FROM domain_dns_records WHERE domain = ?1", [name])?;
        transaction.execute("DELETE FROM domains WHERE name = ?1", [name])?;
        audit(&transaction, now, ("domain-remove", "complete"))?;
        transaction.commit()?;
        Ok(())
    }

    /// Records the results of a check and the state they give.
    pub fn record_domain_checks(
        &mut self,
        name: &str,
        (state, checks): (&str, &str),
        now: i64,
    ) -> Result<(), StoreError> {
        let changed = self.connection.execute(
            "UPDATE domains SET state = ?2, last_checks = ?3, checked_at = ?4 WHERE name = ?1",
            params![name, state, checks, now],
        )?;
        if changed == 0 {
            Err(StoreError::NotFound)
        } else {
            Ok(())
        }
    }
}

fn domain_from(row: &Row<'_>) -> rusqlite::Result<DomainRow> {
    Ok(DomainRow {
        name: row.get(0)?,
        primary: row.get(1)?,
        state: row.get(2)?,
        created: row.get(3)?,
        checked_at: row.get(4)?,
        last_checks: row.get(5)?,
        setup: row.get(6)?,
        setup_error: row.get(7)?,
        mailboxes: row.get(8)?,
        rules: row.get(9)?,
    })
}
