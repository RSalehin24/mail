//! Mailboxes as the dashboard manages them: listing, creation and password changes that run at
//! most once per client `request_id`, and the owner's notes.

use mailadmin_core::{Address, Secret};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};

use crate::accounts::insert_account;
use crate::admin::audit;
use crate::{Store, StoreError};

/// One mailbox as the dashboard lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mailbox {
    /// The address.
    pub address: String,
    /// The owner's name for it.
    pub display_name: String,
    /// The owner's notes.
    pub notes: String,
    /// `active` (other states arrive with deletion, 7.10).
    pub status: String,
    /// Unix time of creation.
    pub created: i64,
    /// Unix time of the last change.
    pub updated: i64,
    /// Whether it has a password, so it can sign in.
    pub has_password: bool,
}

/// A dashboard request that changes a mailbox, identified by the client's `request_id`.
#[derive(Debug, Clone, Copy)]
pub struct Operation<'a> {
    /// The client's UUID for this request.
    pub request_id: &'a str,
    /// The mailbox.
    pub address: &'a Address,
    /// Unix time.
    pub now: i64,
}

/// A new mailbox.
#[derive(Debug, Clone)]
pub struct NewMailbox<'a> {
    /// Argon2id hash of its password.
    pub password_hash: &'a Secret<String>,
    /// The owner's name for it.
    pub display_name: &'a str,
    /// The owner's notes.
    pub notes: &'a str,
}

/// What a journalled request did. A repeated request gets this back without running again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It ran now.
    Done,
    /// The same request ran before; nothing was done again.
    Repeated,
}

const CREATE: &str = "create";
const PASSWORD: &str = "mailbox-password";

impl Store {
    /// Every mailbox, newest first.
    pub fn mailboxes(&self) -> Result<Vec<Mailbox>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT address, display_name, notes, status, created, updated,
             password_hash IS NOT NULL FROM accounts ORDER BY created DESC, address",
        )?;
        let rows = statement.query_map([], mailbox_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// One mailbox, if it exists.
    pub fn mailbox(&self, address: &Address) -> Result<Option<Mailbox>, StoreError> {
        let mailbox = self
            .connection
            .query_row(
                "SELECT address, display_name, notes, status, created, updated,
                 password_hash IS NOT NULL FROM accounts WHERE address = ?1",
                [address.as_str()],
                mailbox_from,
            )
            .optional()?;
        Ok(mailbox)
    }

    /// Creates a mailbox with its folders, password and notes in one transaction.
    pub fn create_mailbox(
        &mut self,
        operation: &Operation<'_>,
        mailbox: &NewMailbox<'_>,
    ) -> Result<Outcome, StoreError> {
        let transaction = self.immediate()?;
        if repeated(&transaction, operation, CREATE)? {
            return Ok(Outcome::Repeated);
        }
        let address = operation.address;
        insert_account(&transaction, address, operation.now)?;
        transaction.execute(
            "UPDATE accounts SET password_hash = ?1, display_name = ?2, notes = ?3
             WHERE address = ?4",
            params![
                mailbox.password_hash.expose(),
                mailbox.display_name,
                mailbox.notes,
                address.as_str()
            ],
        )?;
        finish(transaction, operation, CREATE)
    }

    /// Sets a mailbox's password.
    pub fn reset_mailbox_password(
        &mut self,
        operation: &Operation<'_>,
        password_hash: &Secret<String>,
    ) -> Result<Outcome, StoreError> {
        let transaction = self.immediate()?;
        if repeated(&transaction, operation, PASSWORD)? {
            return Ok(Outcome::Repeated);
        }
        let changed = transaction.execute(
            "UPDATE accounts SET password_hash = ?1, updated = ?2 WHERE address = ?3",
            params![
                password_hash.expose(),
                operation.now,
                operation.address.as_str()
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        // Whoever knew the old password is let out of the webmail too.
        crate::accounts::end_webmail_sessions(&transaction, operation.address)?;
        finish(transaction, operation, PASSWORD)
    }

    /// Replaces the owner's name and notes for a mailbox.
    pub fn set_mailbox_details(
        &mut self,
        address: &Address,
        (display_name, notes): (&str, &str),
        now: i64,
    ) -> Result<(), StoreError> {
        let transaction = self.immediate()?;
        let changed = transaction.execute(
            "UPDATE accounts SET display_name = ?1, notes = ?2, updated = ?3 WHERE address = ?4",
            params![display_name, notes, now, address.as_str()],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        audit(&transaction, now, ("mailbox-metadata", "complete"))?;
        transaction.commit()?;
        Ok(())
    }
}

fn mailbox_from(row: &Row<'_>) -> rusqlite::Result<Mailbox> {
    Ok(Mailbox {
        address: row.get(0)?,
        display_name: row.get(1)?,
        notes: row.get(2)?,
        status: row.get(3)?,
        created: row.get(4)?,
        updated: row.get(5)?,
        has_password: row.get(6)?,
    })
}

/// Whether this request ran before; the same id for another action or mailbox is a conflict.
pub(crate) fn repeated(
    connection: &Connection,
    operation: &Operation<'_>,
    action: &str,
) -> Result<bool, StoreError> {
    let earlier: Option<(String, String)> = connection
        .query_row(
            "SELECT action, subject FROM operations WHERE request_id = ?1",
            [operation.request_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match earlier {
        None => Ok(false),
        Some((done, subject)) if done == action && subject == operation.address.as_str() => {
            Ok(true)
        }
        Some(_) => Err(StoreError::RequestConflict),
    }
}

/// Records the request and its audit line, and commits.
pub(crate) fn finish(
    transaction: Transaction<'_>,
    operation: &Operation<'_>,
    action: &str,
) -> Result<Outcome, StoreError> {
    transaction.execute(
        "INSERT INTO operations (request_id, action, subject, outcome, created)
         VALUES (?1, ?2, ?3, 'complete', ?4)",
        params![
            operation.request_id,
            action,
            operation.address.as_str(),
            operation.now
        ],
    )?;
    transaction.execute(
        "INSERT INTO audit_logs (created, action, outcome, request_id) VALUES (?1, ?2, ?3, ?4)",
        params![operation.now, action, "complete", operation.request_id],
    )?;
    transaction.commit()?;
    Ok(Outcome::Done)
}
