//! Relay settings the owner edits in the dashboard (D-195) and the delivery tests that prove
//! them. The login and API key arrive sealed; the store never sees them in clear.

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::admin::audit;
use crate::{Store, StoreError};

/// The saved relay, with its secrets still sealed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRelay {
    /// Host name.
    pub host: String,
    /// Port (587).
    pub port: u16,
    /// The relay account.
    pub username: String,
    /// Its SMTP key, sealed.
    pub credential: String,
    /// The provider API key for the credit quota, sealed (an empty value sealed when unset).
    pub api_key: String,
    /// Raised by every save; tests of older revisions no longer count.
    pub revision: i64,
}

/// New relay settings, secrets sealed by the caller.
#[derive(Debug, Clone, Copy)]
pub struct RelayChange<'a> {
    /// Host name.
    pub host: &'a str,
    /// Port.
    pub port: u16,
    /// The relay account.
    pub username: &'a str,
    /// The sealed SMTP key.
    pub credential: &'a str,
    /// The sealed API key.
    pub api_key: &'a str,
}

/// One delivery or connection test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayTest {
    /// A random UUID.
    pub id: String,
    /// The relay revision it tested.
    pub revision: i64,
    /// The sender address.
    pub sender: String,
    /// Where the test message went.
    pub recipient: String,
    /// The relay took the connection and the login.
    pub connection_ok: bool,
    /// The relay accepted the message.
    pub accepted: bool,
    /// The owner confirmed it arrived.
    pub confirmed: bool,
    /// Unix time.
    pub created: i64,
}

/// One page of a sender's tests, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestPage {
    /// The tests on the page.
    pub items: Vec<RelayTest>,
    /// Tests of this sender in all.
    pub total: i64,
    /// The page shown (the last one when the asked page is past the end).
    pub page: i64,
}

const EMAIL_CODES: &str = "email_otp_enabled";
const TEST_COLUMNS: &str =
    "id, revision, sender, recipient, connection_ok, accepted, confirmed, created";

impl Store {
    /// The saved relay, if any.
    pub fn relay(&self) -> Result<Option<SavedRelay>, StoreError> {
        let relay = self
            .connection
            .query_row(
                "SELECT host, port, username, credential, api_key, revision
                 FROM relay_settings WHERE id = 1",
                [],
                |row| {
                    Ok(SavedRelay {
                        host: row.get(0)?,
                        port: row.get(1)?,
                        username: row.get(2)?,
                        credential: row.get(3)?,
                        api_key: row.get(4)?,
                        revision: row.get(5)?,
                    })
                },
            )
            .optional()?;
        Ok(relay)
    }

    /// Saves new relay settings as the next revision. Earlier tests stop counting and emailed
    /// codes in flight are dropped. Returns the new revision.
    pub fn save_relay(&mut self, change: &RelayChange<'_>, now: i64) -> Result<i64, StoreError> {
        let transaction = self.immediate()?;
        let previous: Option<i64> = transaction
            .query_row(
                "SELECT revision FROM relay_settings WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let revision = previous.unwrap_or(0) + 1;
        transaction.execute(
            "INSERT OR REPLACE INTO relay_settings
             (id, host, port, username, credential, api_key, revision, readiness_test)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, NULL)",
            params![
                change.host,
                change.port,
                change.username,
                change.credential,
                change.api_key,
                revision
            ],
        )?;
        transaction.execute("DELETE FROM otp_codes", [])?;
        audit(&transaction, now, ("relay-settings", "saved"))?;
        transaction.commit()?;
        Ok(revision)
    }

    /// Records a test before it runs.
    pub fn add_relay_test(&mut self, test: &RelayTest) -> Result<(), StoreError> {
        self.connection.execute(
            &format!(
                "INSERT INTO relay_tests ({TEST_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"
            ),
            params![
                test.id,
                test.revision,
                test.sender,
                test.recipient,
                test.connection_ok,
                test.accepted,
                test.confirmed,
                test.created
            ],
        )?;
        Ok(())
    }

    /// Records how a test went.
    pub fn finish_relay_test(
        &mut self,
        id: &str,
        (connection_ok, accepted): (bool, bool),
        now: i64,
    ) -> Result<(), StoreError> {
        let transaction = self.immediate()?;
        transaction.execute(
            "UPDATE relay_tests SET connection_ok = ?2, accepted = ?3 WHERE id = ?1",
            params![id, connection_ok, accepted],
        )?;
        let outcome = if connection_ok {
            "smtp-accepted"
        } else {
            "failed"
        };
        audit(&transaction, now, ("relay-test", outcome))?;
        transaction.commit()?;
        Ok(())
    }

    /// Marks an accepted test of the current revision, sent to `recipient`, as arrived. When
    /// its sender is `code_sender` it also makes emailed codes ready. `false` if it cannot be
    /// confirmed.
    pub fn confirm_relay_test(
        &mut self,
        id: &str,
        (recipient, code_sender): (&str, &str),
        now: i64,
    ) -> Result<bool, StoreError> {
        let transaction = self.immediate()?;
        let test = transaction
            .query_row(
                &format!("SELECT {TEST_COLUMNS} FROM relay_tests WHERE id = ?1"),
                [id],
                test_from,
            )
            .optional()?;
        let current = current_revision(&transaction)?;
        let Some(test) = test.filter(|test| {
            test.accepted && test.recipient == recipient && Some(test.revision) == current
        }) else {
            return Ok(false);
        };
        transaction.execute("UPDATE relay_tests SET confirmed = 1 WHERE id = ?1", [id])?;
        if test.sender == code_sender {
            transaction.execute(
                "UPDATE relay_settings SET readiness_test = ?1 WHERE id = 1",
                [id],
            )?;
        }
        audit(&transaction, now, ("relay-receipt", "confirmed"))?;
        transaction.commit()?;
        Ok(true)
    }

    /// Whether a confirmed delivery from `sender` to `recipient` proves the current revision,
    /// which emailed sign-in codes need.
    pub fn codes_deliverable(&self, sender: &str, recipient: &str) -> Result<bool, StoreError> {
        let found = self
            .connection
            .query_row(
                "SELECT 1 FROM relay_settings r JOIN relay_tests t
                 ON r.readiness_test = t.id AND r.revision = t.revision
                 WHERE r.id = 1 AND t.sender = ?1 AND t.recipient = ?2 AND t.accepted = 1
                 AND t.confirmed = 1",
                params![sender, recipient],
                |_| Ok(()),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// The newest tests of a sender under one revision.
    pub fn recent_relay_tests(
        &self,
        sender: &str,
        revision: i64,
        limit: i64,
    ) -> Result<Vec<RelayTest>, StoreError> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {TEST_COLUMNS} FROM relay_tests WHERE sender = ?1 AND revision = ?2
             ORDER BY created DESC, id DESC LIMIT ?3"
        ))?;
        let rows = statement.query_map(params![sender, revision, limit], test_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Whether any test from `sender` under `revision` was confirmed, however many came after.
    pub fn sender_confirmed(&self, sender: &str, revision: i64) -> Result<bool, StoreError> {
        let found = self
            .connection
            .query_row(
                "SELECT 1 FROM relay_tests WHERE sender = ?1 AND revision = ?2 AND confirmed = 1",
                params![sender, revision],
                |_| Ok(()),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// One page of a sender's tests over all revisions, newest first.
    pub fn relay_test_page(
        &self,
        sender: &str,
        (page, size): (i64, i64),
    ) -> Result<TestPage, StoreError> {
        let total: i64 = self.connection.query_row(
            "SELECT count(*) FROM relay_tests WHERE sender = ?1",
            [sender],
            |row| row.get(0),
        )?;
        let last = ((total + size - 1) / size.max(1)).max(1);
        let page = page.clamp(1, last);
        let mut statement = self.connection.prepare(&format!(
            "SELECT {TEST_COLUMNS} FROM relay_tests WHERE sender = ?1
             ORDER BY created DESC, id DESC LIMIT ?2 OFFSET ?3"
        ))?;
        let rows = statement.query_map(params![sender, size, (page - 1) * size], test_from)?;
        let items = rows.collect::<Result<_, _>>()?;
        Ok(TestPage { items, total, page })
    }

    /// Whether the owner turned emailed sign-in codes on.
    pub fn email_codes_enabled(&self) -> Result<bool, StoreError> {
        let value: Option<bool> = self
            .connection
            .query_row(
                "SELECT value FROM security_preferences WHERE key = ?1",
                [EMAIL_CODES],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value.unwrap_or(false))
    }

    /// Turns emailed sign-in codes on or off; off also drops codes in flight.
    pub fn set_email_codes(&mut self, enabled: bool, now: i64) -> Result<(), StoreError> {
        let transaction = self.immediate()?;
        transaction.execute(
            "INSERT INTO security_preferences (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![EMAIL_CODES, enabled],
        )?;
        if !enabled {
            transaction.execute("DELETE FROM otp_codes", [])?;
        }
        let outcome = if enabled { "enabled" } else { "disabled" };
        audit(&transaction, now, ("email-otp", outcome))?;
        transaction.commit()?;
        Ok(())
    }
}

fn current_revision(connection: &Connection) -> Result<Option<i64>, StoreError> {
    Ok(connection
        .query_row(
            "SELECT revision FROM relay_settings WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .optional()?)
}

fn test_from(row: &Row<'_>) -> rusqlite::Result<RelayTest> {
    Ok(RelayTest {
        id: row.get(0)?,
        revision: row.get(1)?,
        sender: row.get(2)?,
        recipient: row.get(3)?,
        connection_ok: row.get(4)?,
        accepted: row.get(5)?,
        confirmed: row.get(6)?,
        created: row.get(7)?,
    })
}
