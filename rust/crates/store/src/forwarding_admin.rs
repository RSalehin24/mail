//! Forwarding rules as the dashboard manages them (7.6): listing with the queue's view of
//! each rule, and changes guarded by a revision so two tabs cannot overwrite each other.

use rusqlite::{Connection, OptionalExtension, params};

use crate::admin::audit;
use crate::{Forwarding, Store, StoreError};

const REVISION_KEY: &str = "forwarding_revision";

/// One rule with what the queue holds for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleRow {
    /// The address of ours.
    pub address: String,
    /// The outside address.
    pub destination: String,
    /// Whether it forwards.
    pub enabled: bool,
    /// Whether the mailbox keeps a copy.
    pub keep_local: bool,
    /// Copies waiting in the queue.
    pub pending: i64,
    /// Waiting copies that already failed at least once.
    pub attention: i64,
    /// Unix time of the last change.
    pub updated: i64,
}

/// A change to the rules, made only if nobody changed them since `revision`.
#[derive(Debug, Clone)]
pub enum RuleChange {
    /// Adds or replaces a rule, enabled or not.
    Save {
        /// The rule.
        rule: Forwarding,
        /// Whether it forwards.
        enabled: bool,
    },
    /// Removes the rule of an address (nothing if it has none).
    Remove(String),
}

impl Store {
    /// Every rule, by address.
    pub fn forwarding_rules(&self) -> Result<Vec<RuleRow>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT r.address, r.destination, r.enabled, r.keep_local, r.updated,
                 (SELECT count(*) FROM outbound o WHERE o.sender = r.address
                  AND o.forward = 1 AND o.bounce_pending = 0),
                 (SELECT count(*) FROM outbound o WHERE o.sender = r.address
                  AND o.forward = 1 AND o.bounce_pending = 0 AND o.attempts > 0)
             FROM forwarding_rules r ORDER BY r.address",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(RuleRow {
                address: row.get(0)?,
                destination: row.get(1)?,
                enabled: row.get(2)?,
                keep_local: row.get(3)?,
                updated: row.get(4)?,
                pending: row.get(5)?,
                attention: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The revision of the rules; every change raises it.
    pub fn forwarding_revision(&self) -> Result<i64, StoreError> {
        revision(&self.connection)
    }

    /// Makes `change` if the rules are still at `revision`.
    pub fn change_forwarding(
        &mut self,
        change: &RuleChange,
        revision_seen: i64,
        now: i64,
    ) -> Result<(), StoreError> {
        if let RuleChange::Save { rule, .. } = change {
            self.check_forwarding(rule)?;
        }
        let transaction = self.immediate()?;
        if revision(&transaction)? != revision_seen {
            return Err(StoreError::RevisionChanged);
        }
        let cancel = stops_copies(&transaction, change)?;
        let action = match change {
            RuleChange::Save { rule, enabled } => {
                save(&transaction, rule, *enabled, now)?;
                "forwarding_save"
            }
            RuleChange::Remove(address) => {
                transaction
                    .execute("DELETE FROM forwarding_rules WHERE address = ?1", [address])?;
                "forwarding_remove"
            }
        };
        transaction.execute(
            "INSERT INTO meta (key, value) VALUES (?1, 1)
             ON CONFLICT (key) DO UPDATE SET value = value + 1",
            [REVISION_KEY],
        )?;
        audit(&transaction, now, (action, "complete"))?;
        transaction.commit()?;
        // Copies queued for the old destination are not sent after the owner stopped them.
        if let Some(address) = cancel {
            self.cancel_forwards(&address)?;
        }
        Ok(())
    }

    /// Makes the waiting copies of an enabled rule due now; `false` if the rule is missing or
    /// disabled.
    pub fn retry_forwards(&mut self, address: &str, now: i64) -> Result<bool, StoreError> {
        let transaction = self.immediate()?;
        let destination: Option<String> = transaction
            .query_row(
                "SELECT destination FROM forwarding_rules WHERE address = ?1 AND enabled = 1",
                [address],
                |row| row.get(0),
            )
            .optional()?;
        if destination.is_none() {
            return Ok(false);
        }
        transaction.execute(
            "UPDATE outbound SET next_attempt = ?2 WHERE sender = ?1 AND forward = 1
             AND bounce_pending = 0",
            params![address, now],
        )?;
        audit(&transaction, now, ("forwarding_retry", "complete"))?;
        transaction.commit()?;
        Ok(true)
    }
}

/// The address whose queued copies a change stops: a removal, a disabled rule, or a rule now
/// leading elsewhere.
fn stops_copies(
    connection: &Connection,
    change: &RuleChange,
) -> Result<Option<String>, StoreError> {
    let (address, destination, enabled) = match change {
        RuleChange::Remove(address) => return Ok(Some(address.clone())),
        RuleChange::Save { rule, enabled } => {
            (rule.address.as_str(), rule.destination.as_str(), *enabled)
        }
    };
    let current: Option<String> = connection
        .query_row(
            "SELECT destination FROM forwarding_rules WHERE address = ?1",
            [address],
            |row| row.get(0),
        )
        .optional()?;
    let redirected = current.is_some_and(|current| current != destination);
    Ok((!enabled || redirected).then(|| address.to_owned()))
}

fn revision(connection: &Connection) -> Result<i64, StoreError> {
    let value: Option<i64> = connection
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [REVISION_KEY],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value.unwrap_or(0))
}

fn save(
    connection: &Connection,
    rule: &Forwarding,
    enabled: bool,
    now: i64,
) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO forwarding_rules (address, destination, enabled, keep_local, created, updated)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT (address) DO UPDATE SET destination = ?2, enabled = ?3, keep_local = ?4,
             updated = ?5",
        params![
            rule.address.as_str(),
            rule.destination.as_str(),
            enabled,
            rule.keep_local,
            now
        ],
    )?;
    Ok(())
}
