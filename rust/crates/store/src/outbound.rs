//! The outbound queue's records: one file per message in `queue/`, one row per recipient
//! (03-PROTOCOLS section 3). A message counts as queued only once its file and all its rows
//! are on disk, the same rule as for delivery (02-ARCHITECTURE section 4.3).

use mailadmin_core::Address;
use rusqlite::{Connection, Params, Row, Transaction, TransactionBehavior, params};

use crate::{Store, StoreError, reserve};

/// One recipient of a queued message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OutboundId(pub i64);

/// A message to queue.
#[derive(Debug, Clone, Copy)]
pub struct NewOutbound<'a> {
    /// The message as it will be sent.
    pub bytes: &'a [u8],
    /// The envelope sender; `None` is the null sender (`MAIL FROM:<>`).
    pub sender: Option<&'a Address>,
    /// Everyone it goes to; each gets a row of their own.
    pub recipients: &'a [Address],
}

/// One recipient waiting for the relay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outbound {
    /// Its row.
    pub id: OutboundId,
    /// The message file, shared by every recipient of the message.
    pub file: String,
    /// The envelope sender; `None` is the null sender.
    pub sender: Option<Address>,
    /// Where it goes.
    pub recipient: Address,
    /// When it was queued, in Unix seconds.
    pub created: i64,
    /// Attempts that failed so far.
    pub attempts: u32,
    /// What the last failed attempt said; empty before the first.
    pub last_error: String,
    /// Given up: only the bounce is left to do.
    pub bounce_pending: bool,
}

/// What is due, and how many unreadable rows were set aside on the way.
#[derive(Debug, Default)]
pub struct Due {
    /// Recipients to handle now.
    pub rows: Vec<Outbound>,
    /// Rows whose addresses cannot be read; they are parked (never due) and kept for the
    /// operator, so one bad row cannot stop the queue.
    pub parked: usize,
}

/// `next_attempt` of a parked row.
const PARKED: i64 = i64::MAX;

impl Store {
    /// Queues a message for each recipient, due at `now`, and returns one id per recipient.
    /// The synced file comes first, then all rows in one transaction; a failure leaves nothing
    /// queued.
    pub fn enqueue(
        &mut self,
        message: NewOutbound<'_>,
        now: i64,
    ) -> Result<Vec<OutboundId>, StoreError> {
        self.enqueue_marked(message, now, false)
    }

    /// Queues a copy made by a forwarding rule, marked so that changing the rule can take it
    /// back (`cancel_forwards`).
    pub fn enqueue_forward(
        &mut self,
        message: NewOutbound<'_>,
        now: i64,
    ) -> Result<Vec<OutboundId>, StoreError> {
        self.enqueue_marked(message, now, true)
    }

    /// Takes every queued forwarded copy from `address` off the queue (its rule was removed,
    /// disabled or redirected, or its mailbox deleted). Bounces already due are left alone.
    pub fn cancel_forwards(&mut self, address: &str) -> Result<(), StoreError> {
        let ids: Vec<i64> = self
            .connection
            .prepare(
                "SELECT id FROM outbound WHERE sender = ?1 AND forward = 1 AND bounce_pending = 0",
            )?
            .query_map([address], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for id in ids {
            match self.dequeue(OutboundId(id)) {
                Ok(()) | Err(StoreError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn enqueue_marked(
        &mut self,
        message: NewOutbound<'_>,
        now: i64,
        forward: bool,
    ) -> Result<Vec<OutboundId>, StoreError> {
        if message.recipients.is_empty() {
            return Err(StoreError::NoRecipients);
        }
        let name = self.files.stage(message.bytes)?;
        self.files.publish_outbound(&name)?;
        let recorded = self.record_outbound(&name, message, (now, forward));
        if recorded.is_err() {
            self.discard_outbound(&name);
        }
        recorded
    }

    fn record_outbound(
        &mut self,
        name: &str,
        message: NewOutbound<'_>,
        (now, forward): (i64, bool),
    ) -> Result<Vec<OutboundId>, StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sender = message.sender.map_or("", Address::as_str);
        let mut ids = Vec::with_capacity(message.recipients.len());
        for recipient in message.recipients {
            transaction.execute(
                "INSERT INTO outbound (file, sender, recipient, created, next_attempt, forward)
                 VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
                params![name, sender, recipient.as_str(), now, forward],
            )?;
            ids.push(OutboundId(transaction.last_insert_rowid()));
        }
        transaction.commit()?;
        Ok(ids)
    }

    /// Cleans up after rows that could not be written, the way `discard` does for delivery:
    /// the file goes only once a commit proves that no row for it can come back.
    fn discard_outbound(&mut self, name: &str) {
        let forgotten = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(StoreError::from)
            .and_then(|transaction| {
                transaction.execute("DELETE FROM outbound WHERE file = ?1", [name])?;
                note_discard(&transaction)?;
                transaction.commit()?;
                Ok(())
            });
        if forgotten.is_ok() {
            // Enqueueing already failed; a file left here is quarantined at the next start.
            let _ = self.files.remove_outbound(name);
        }
    }

    /// Up to `limit` recipients whose next attempt is due at `now`, the longest waiting first.
    pub fn due_outbound(&mut self, now: i64, limit: usize) -> Result<Due, StoreError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let stored = {
            let mut statement = self.connection.prepare(
                "SELECT id, file, sender, recipient, created, attempts, last_error, bounce_pending
                 FROM outbound WHERE next_attempt <= ?1 ORDER BY next_attempt, id LIMIT ?2",
            )?;
            let rows = statement.query_map(params![now.min(PARKED - 1), limit], read_row)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let mut due = Due::default();
        for row in stored {
            let id = row.id;
            match row.into_outbound() {
                Ok(outbound) => due.rows.push(outbound),
                Err(_) => {
                    self.connection.execute(
                        "UPDATE outbound SET next_attempt = ?2, last_error = 'unreadable row'
                         WHERE id = ?1",
                        params![id, PARKED],
                    )?;
                    due.parked += 1;
                }
            }
        }
        Ok(due)
    }

    /// The bytes of a queued message.
    pub fn outbound_message(&self, file: &str) -> Result<Vec<u8>, StoreError> {
        Ok(std::fs::read(self.files.outbound_path(file))?)
    }

    /// Records a failed attempt and when to try again.
    pub fn postpone_outbound(
        &mut self,
        id: OutboundId,
        next_attempt: i64,
        error: &str,
    ) -> Result<(), StoreError> {
        self.update_row(
            "UPDATE outbound SET attempts = attempts + 1, next_attempt = ?2, last_error = ?3
             WHERE id = ?1",
            params![id.0, next_attempt, error],
        )
    }

    /// Gives a recipient up: it is not sent again, and stays due until its bounce is stored.
    pub fn give_up_outbound(&mut self, id: OutboundId, error: &str) -> Result<(), StoreError> {
        self.update_row(
            "UPDATE outbound SET bounce_pending = 1, last_error = ?2 WHERE id = ?1",
            params![id.0, error],
        )
    }

    /// Changes one row. On a full disk the reserve is given up for it: a recipient that is
    /// not recorded as tried would be sent again and again.
    fn update_row(&mut self, sql: &str, values: impl Params + Copy) -> Result<(), StoreError> {
        let connection = &self.connection;
        let changed = reserve::retrying(&self.directory, || Ok(connection.execute(sql, values)?))?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Takes a recipient off the queue (sent, or bounced), and the file with its last
    /// recipient. A crash between the two leaves a file without rows, which repair sets aside.
    pub fn dequeue(&mut self, id: OutboundId) -> Result<(), StoreError> {
        // Taking mail off must work on a full disk: it is what makes room.
        let connection = &mut self.connection;
        let (file, others) = reserve::retrying(&self.directory, || remove_row(connection, id))?;
        if others == 0 {
            self.files.remove_outbound(&file)?;
        }
        Ok(())
    }

    /// The file names the queue's rows point to.
    pub(crate) fn recorded_outbound(&self) -> Result<Vec<String>, StoreError> {
        let mut statement = self
            .connection
            .prepare("SELECT DISTINCT file FROM outbound")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// Deletes a row; returns its file and how many rows still use that file.
fn remove_row(connection: &mut Connection, id: OutboundId) -> Result<(String, i64), StoreError> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let file: String = transaction
        .query_row("SELECT file FROM outbound WHERE id = ?1", [id.0], |row| {
            row.get(0)
        })
        .map_err(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => StoreError::NotFound,
            other => other.into(),
        })?;
    transaction.execute("DELETE FROM outbound WHERE id = ?1", [id.0])?;
    let others: i64 = transaction.query_row(
        "SELECT count(*) FROM outbound WHERE file = ?1",
        [&file],
        |row| row.get(0),
    )?;
    transaction.commit()?;
    Ok((file, others))
}

/// Makes a commit that always writes; see `discard`.
pub(crate) fn note_discard(transaction: &Transaction<'_>) -> Result<(), StoreError> {
    transaction.execute(
        "INSERT INTO meta (key, value) VALUES ('discarded', 1)
         ON CONFLICT (key) DO UPDATE SET value = value + 1",
        [],
    )?;
    Ok(())
}

/// A row as stored, before its addresses are checked.
struct StoredRow {
    id: i64,
    file: String,
    sender: String,
    recipient: String,
    created: i64,
    attempts: u32,
    last_error: String,
    bounce_pending: bool,
}

fn read_row(row: &Row<'_>) -> rusqlite::Result<StoredRow> {
    Ok(StoredRow {
        id: row.get(0)?,
        file: row.get(1)?,
        sender: row.get(2)?,
        recipient: row.get(3)?,
        created: row.get(4)?,
        attempts: row.get(5)?,
        last_error: row.get(6)?,
        bounce_pending: row.get(7)?,
    })
}

impl StoredRow {
    fn into_outbound(self) -> Result<Outbound, StoreError> {
        let address = |text: &str| Address::parse(text).map_err(|_| StoreError::Corrupt);
        let sender = match self.sender.as_str() {
            "" => None,
            written => Some(address(written)?),
        };
        Ok(Outbound {
            id: OutboundId(self.id),
            recipient: address(&self.recipient)?,
            file: self.file,
            sender,
            created: self.created,
            attempts: self.attempts,
            last_error: self.last_error,
            bounce_pending: self.bounce_pending,
        })
    }
}
