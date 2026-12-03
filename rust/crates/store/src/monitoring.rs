//! What the monitors keep (7.9, D-204): events counted over a window (failed sign-ins, relay
//! refusals), the last condition of each alert, and the outbox of alert mails. An alert mail is
//! queued only when a condition changes, so a lasting fault sends one mail, not one per round.

use rusqlite::{OptionalExtension, params};

use crate::{Store, StoreError};

/// Alert mails that may wait at once (00-INVENTORY 8.3).
const OUTBOX_LIMIT: i64 = 256;
/// Events are kept one hour, the longest window the monitors look back over; each new event
/// takes the old ones away, so the table stays small whether or not a monitor runs.
pub const EVENT_RETENTION_SECONDS: i64 = 3600;

/// Something the monitors count over a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A wrong password or factor at the dashboard, IMAP or submission.
    SignInFailure,
    /// The relay refused our login or a whole message.
    RelayRefusal,
}

impl Event {
    const fn kind(self) -> &'static str {
        match self {
            Self::SignInFailure => "sign_in_failure",
            Self::RelayRefusal => "relay_refusal",
        }
    }
}

/// One change of an alert's condition, as its mail reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertEvent {
    /// Unique, for the mail's reference.
    pub id: String,
    /// The alert, for example `host_capacity`.
    pub name: String,
    /// Its new condition, for example `low` or `recovered`.
    pub condition: String,
    /// Unix time it was seen.
    pub observed_at: i64,
}

/// An alert mail waiting to go, with how often it was tried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAlert {
    /// What it reports.
    pub event: AlertEvent,
    /// Failed attempts so far.
    pub attempts: i64,
}

/// How the outbound queue is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueHealth {
    /// Recipients waiting.
    pub waiting: i64,
    /// Unix time the oldest of them was queued.
    pub oldest: Option<i64>,
}

impl Store {
    /// Counts one event at `at`, forgetting those of its kind older than the retention.
    pub fn note_event(&mut self, event: Event, at: i64) -> Result<(), StoreError> {
        let transaction = self.immediate()?;
        transaction.execute(
            "DELETE FROM monitor_events WHERE kind = ?1 AND at < ?2",
            params![event.kind(), at - EVENT_RETENTION_SECONDS],
        )?;
        transaction.execute(
            "INSERT INTO monitor_events (kind, at) VALUES (?1, ?2)",
            params![event.kind(), at],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// How many `event`s happened at or after `since`.
    pub fn events_since(&self, event: Event, since: i64) -> Result<i64, StoreError> {
        Ok(self.connection.query_row(
            "SELECT count(*) FROM monitor_events WHERE kind = ?1 AND at >= ?2",
            params![event.kind(), since],
            |row| row.get(0),
        )?)
    }

    /// Recipients waiting in the outbound queue and the age of the oldest.
    pub fn queue_health(&self) -> Result<QueueHealth, StoreError> {
        Ok(self
            .connection
            .query_row("SELECT count(*), min(created) FROM outbound", [], |row| {
                Ok(QueueHealth {
                    waiting: row.get(0)?,
                    oldest: row.get(1)?,
                })
            })?)
    }

    /// The last condition of an alert and when it was seen.
    pub fn alert_condition(&self, name: &str) -> Result<Option<(String, i64)>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT condition, observed_at FROM alert_state WHERE name = ?1",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    /// Records an alert's condition. A change queues its mail; the first condition ever seen
    /// queues one only when it is not `healthy` (a new server has nothing to recover from).
    /// Returns whether a mail was queued. With the outbox full nothing changes.
    pub fn record_condition(
        &mut self,
        event: &AlertEvent,
        healthy: bool,
    ) -> Result<bool, StoreError> {
        let transaction = self.immediate()?;
        let previous: Option<String> = transaction
            .query_row(
                "SELECT condition FROM alert_state WHERE name = ?1",
                [&event.name],
                |row| row.get(0),
            )
            .optional()?;
        let send = match previous.as_deref() {
            Some(previous) => previous != event.condition,
            None => !healthy,
        };
        if send {
            let waiting: i64 =
                transaction.query_row("SELECT count(*) FROM alert_outbox", [], |row| row.get(0))?;
            if waiting >= OUTBOX_LIMIT {
                return Err(StoreError::AlertOutboxFull);
            }
            transaction.execute(
                "INSERT INTO alert_outbox (id, name, condition, observed_at, next_attempt)
                 VALUES (?1, ?2, ?3, ?4, ?4)",
                params![event.id, event.name, event.condition, event.observed_at],
            )?;
        }
        transaction.execute(
            "INSERT INTO alert_state (name, condition, observed_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (name) DO UPDATE SET condition = ?2, observed_at = ?3",
            params![event.name, event.condition, event.observed_at],
        )?;
        transaction.commit()?;
        Ok(send)
    }

    /// Alert mails due at `now`, oldest first.
    pub fn due_alerts(&self, now: i64, limit: usize) -> Result<Vec<PendingAlert>, StoreError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut statement = self.connection.prepare(
            "SELECT id, name, condition, observed_at, attempts FROM alert_outbox
             WHERE next_attempt <= ?1 ORDER BY observed_at, id LIMIT ?2",
        )?;
        let rows = statement.query_map(params![now, limit], |row| {
            Ok(PendingAlert {
                event: AlertEvent {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    condition: row.get(2)?,
                    observed_at: row.get(3)?,
                },
                attempts: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The relay took an alert mail.
    pub fn alert_delivered(&mut self, id: &str) -> Result<(), StoreError> {
        self.connection
            .execute("DELETE FROM alert_outbox WHERE id = ?1", [id])?;
        Ok(())
    }

    /// An alert mail failed; it is tried again at `next_attempt`.
    pub fn alert_postponed(&mut self, id: &str, next_attempt: i64) -> Result<(), StoreError> {
        self.connection.execute(
            "UPDATE alert_outbox SET attempts = attempts + 1, next_attempt = ?2 WHERE id = ?1",
            params![id, next_attempt],
        )?;
        Ok(())
    }
}
