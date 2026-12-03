//! Sending the outbound queue through the relay, and settling what happened to each
//! recipient: sent, tried again later, or bounced to a local sender (03-PROTOCOLS section 3).

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use mailadmin_core::Address;
use mailadmin_queue::{Failure, Notice, bounce, next_attempt};
use mailadmin_store::{Event, Flags, NewMessage, Outbound, OutboundId, Store, StoreError};
use tokio::task::spawn_blocking;

use crate::{Changes, Envelope, Outcome, RelayConnection, RelayError, RelaySettings};

/// Recipients sent in one round, over one relay connection.
const BATCH: usize = 50;
/// How often the queue is looked at when nothing wakes it.
const ROUND_EVERY: Duration = Duration::from_secs(30);
/// How long a bounce that could not be stored waits before it is tried again.
const BOUNCE_RETRY: i64 = 60 * 60;

/// Where the relay is and how to sign in, as it is saved at the moment of asking: the owner
/// can change it in the dashboard while the worker runs (D-195).
pub trait RelaySource: std::fmt::Debug + Send + Sync {
    /// The current settings, or `None` while no relay is saved (mail then waits in the queue).
    fn current(&self) -> Option<RelaySettings>;
}

/// Fixed settings, for tests and tools.
impl RelaySource for RelaySettings {
    fn current(&self) -> Option<RelaySettings> {
        Some(self.clone())
    }
}

/// What the worker needs.
#[derive(Debug)]
pub struct Sending {
    /// The open store.
    pub store: Arc<Mutex<Store>>,
    /// Where the relay is.
    pub relay: Arc<dyn RelaySource>,
    /// This server's name, for bounces.
    pub hostname: String,
    /// Raised when a bounce is put into a mailbox.
    pub changes: Changes,
}

/// Sends the queue, one round at a time.
#[derive(Debug, Clone)]
pub struct QueueWorker(Arc<Sending>);

/// What a round found out, recorded once it is over.
#[derive(Debug, Default)]
struct Settled {
    sent: Vec<OutboundId>,
    failed: Vec<(Outbound, Outcome)>,
    /// Given up in an earlier round; only their bounce is left.
    pending: Vec<(Outbound, String)>,
    /// Times the relay refused our login or a whole message (counted for the monitors).
    refusals: usize,
}

impl Settled {
    fn add(&mut self, rows: Vec<Outbound>, outcomes: Vec<Outcome>) {
        for (row, outcome) in rows.into_iter().zip(outcomes) {
            match outcome {
                Outcome::Sent => self.sent.push(row.id),
                failed => self.failed.push((row, failed)),
            }
        }
    }

    fn retry_all(&mut self, rows: impl IntoIterator<Item = Outbound>, error: &str) {
        let retry = |row| (row, Outcome::Retry(error.to_owned()));
        self.failed.extend(rows.into_iter().map(retry));
    }
}

impl QueueWorker {
    /// A worker over `sending`.
    #[must_use]
    pub fn new(sending: Sending) -> Self {
        Self(Arc::new(sending))
    }

    /// Runs rounds until `shutdown` completes. A round cut short by shutdown may leave a
    /// recipient the relay accepted in the queue; it is sent again (at least once, never lost).
    pub async fn run(self, shutdown: impl Future<Output = ()>) {
        tokio::pin!(shutdown);
        loop {
            let pause = tokio::select! {
                () = &mut shutdown => return,
                handled = self.round(crate::local_delivery::unix_time()) => match handled {
                    Ok(count) if count >= BATCH => Duration::ZERO,
                    Ok(_) => ROUND_EVERY,
                    Err(error) => {
                        tracing::error!(component = "queue", %error, "queue round failed");
                        ROUND_EVERY
                    }
                },
            };
            tokio::select! {
                () = &mut shutdown => return,
                () = tokio::time::sleep(pause) => {}
            }
        }
    }

    /// Sends what is due at `now` and records the outcome. Returns how many recipients it
    /// handled.
    pub async fn round(&self, now: i64) -> Result<usize, StoreError> {
        let source = Arc::clone(&self.0.relay);
        let Ok(Some(relay)) = spawn_blocking(move || source.current()).await else {
            // Nothing is tried, so no attempt is counted against the queued mail.
            return Ok(0);
        };
        let due = self
            .blocking(move |store| store.due_outbound(now, BATCH))
            .await?;
        if due.parked > 0 {
            tracing::error!(
                component = "queue",
                rows = due.parked,
                "unreadable queue rows parked"
            );
        }
        let handled = due.rows.len();
        if handled == 0 {
            return Ok(0);
        }
        let (pending, to_send): (Vec<Outbound>, Vec<Outbound>) =
            due.rows.into_iter().partition(|row| row.bounce_pending);
        let mut settled = if to_send.is_empty() {
            Settled::default()
        } else {
            self.send(&relay, by_file(to_send, |row| &row.file)).await?
        };
        settled.pending = pending
            .into_iter()
            .map(|row| {
                let error = row.last_error.clone();
                (row, error)
            })
            .collect();
        let shared = Arc::clone(&self.0);
        self.blocking(move |store| {
            let round = Round {
                sending: &shared,
                now,
            };
            record(store, &round, settled)
        })
        .await?;
        Ok(handled)
    }

    /// Hands each message to the relay. A failed connection leaves everything not yet sent
    /// to be tried again.
    async fn send(
        &self,
        relay: &RelaySettings,
        messages: Vec<Vec<Outbound>>,
    ) -> Result<Settled, StoreError> {
        let mut settled = Settled::default();
        let mut connection = match RelayConnection::open(relay).await {
            Ok(connection) => connection,
            Err(error) => {
                if matches!(error, RelayError::Refused(_) | RelayError::NoAuthPlain) {
                    settled.refusals += 1;
                }
                tracing::warn!(component = "queue", %error, "relay unavailable");
                settled.retry_all(messages.into_iter().flatten(), &error.to_string());
                return Ok(settled);
            }
        };
        let mut remaining = messages.into_iter();
        while let Some(rows) = remaining.next() {
            let Some(bytes) = self.message_of(&rows).await? else {
                settled.retry_all(rows, "message file unreadable");
                continue;
            };
            let recipients: Vec<Address> = rows.iter().map(|row| row.recipient.clone()).collect();
            let sender = rows.first().and_then(|row| row.sender.clone());
            let envelope = Envelope {
                sender: sender.as_ref(),
                recipients: &recipients,
                message: &bytes,
            };
            match connection.send(envelope).await {
                Ok(outcomes) => {
                    // The sender's refusal (`MAIL FROM`) reaches every recipient alike.
                    let all_refused = outcomes
                        .iter()
                        .all(|outcome| matches!(outcome, Outcome::Refused(_)));
                    if all_refused && !outcomes.is_empty() {
                        settled.refusals += 1;
                    }
                    settled.add(rows, outcomes);
                }
                Err(error) => {
                    tracing::warn!(component = "queue", %error, "relay connection failed");
                    let unsent = rows.into_iter().chain(remaining.flatten());
                    settled.retry_all(unsent, &error.to_string());
                    return Ok(settled);
                }
            }
        }
        connection.close().await;
        Ok(settled)
    }

    /// The bytes of the message these rows share, or `None` if its file cannot be read.
    async fn message_of(&self, rows: &[Outbound]) -> Result<Option<Vec<u8>>, StoreError> {
        let Some(file) = rows.first().map(|row| row.file.clone()) else {
            return Ok(None);
        };
        match self
            .blocking(move |store| store.outbound_message(&file))
            .await
        {
            Ok(bytes) => Ok(Some(bytes)),
            Err(StoreError::Io(error)) => {
                tracing::error!(component = "queue", %error, "queued message unreadable");
                Ok(None)
            }
            Err(other) => Err(other),
        }
    }

    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Store) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let shared = Arc::clone(&self.0);
        spawn_blocking(move || work(&mut lock(&shared.store)))
            .await
            .map_err(|_| StoreError::Io(std::io::ErrorKind::Interrupted.into()))?
    }
}

fn lock(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    // The store's own transactions keep it consistent if a holder panicked.
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Items grouped by the message file they belong to, in the order they came.
fn by_file<T>(items: Vec<T>, file: impl Fn(&T) -> &str) -> Vec<Vec<T>> {
    let mut groups: Vec<Vec<T>> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    for item in items {
        let key = file(&item).to_owned();
        let position = *positions.entry(key).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        if let Some(group) = groups.get_mut(position) {
            group.push(item);
        }
    }
    groups
}

/// The settings and moment of one round.
struct Round<'a> {
    sending: &'a Sending,
    now: i64,
}

/// Takes sent recipients off the queue, postpones those that may still go, and bounces the
/// rest. Sent ones go first, so a bounce still finds the message file.
fn record(store: &mut Store, round: &Round<'_>, settled: Settled) -> Result<(), StoreError> {
    for _ in 0..settled.refusals {
        store.note_event(Event::RelayRefusal, round.now)?;
    }
    for id in settled.sent {
        store.dequeue(id)?;
    }
    let mut given_up = settled.pending;
    for failed in settled.failed {
        given_up.extend(postpone_or_give_up(store, failed, round.now)?);
    }
    for failures in by_file(given_up, |(row, _)| &row.file) {
        // One bounce that cannot be stored (a full disk) must not hold up the others.
        if let Err(error) = bounce_message(store, round, &failures) {
            tracing::error!(component = "queue", %error, "bounce not stored, tried again later");
            for (row, error) in &failures {
                store.postpone_outbound(row.id, round.now + BOUNCE_RETRY, error)?;
            }
        }
    }
    Ok(())
}

/// Postpones a temporary failure while the message may still wait; otherwise it is given up.
fn postpone_or_give_up(
    store: &mut Store,
    (row, outcome): (Outbound, Outcome),
    now: i64,
) -> Result<Option<(Outbound, String)>, StoreError> {
    let error = match outcome {
        Outcome::Sent => {
            store.dequeue(row.id)?;
            return Ok(None);
        }
        Outcome::Refused(error) => {
            store.give_up_outbound(row.id, &error)?;
            return Ok(Some((row, error)));
        }
        Outcome::Retry(error) => error,
    };
    match next_attempt(row.attempts + 1, row.created, now) {
        Some(when) => {
            store.postpone_outbound(row.id, when, &error)?;
            Ok(None)
        }
        None => {
            store.give_up_outbound(row.id, &error)?;
            Ok(Some((row, error)))
        }
    }
}

/// One notification for the failed recipients of one message, then their rows go.
fn bounce_message(
    store: &mut Store,
    round: &Round<'_>,
    failures: &[(Outbound, String)],
) -> Result<(), StoreError> {
    if !notify_sender(store, round, failures)? {
        tracing::info!(
            component = "queue",
            recipients = failures.len(),
            "dropped undeliverable mail without a local sender"
        );
    }
    for (row, _) in failures {
        store.dequeue(row.id)?;
    }
    Ok(())
}

/// Puts the notification into the sender's INBOX. Only a local sender gets one (no
/// backscatter); the null sender never does (no bounce of a bounce). Returns whether it did.
fn notify_sender(
    store: &mut Store,
    round: &Round<'_>,
    failures: &[(Outbound, String)],
) -> Result<bool, StoreError> {
    let Some((first, _)) = failures.first() else {
        return Ok(false);
    };
    let Some(sender) = &first.sender else {
        return Ok(false);
    };
    let Some(inbox) = local_inbox(store, sender)? else {
        return Ok(false);
    };
    let original = store.outbound_message(&first.file).unwrap_or_default();
    let listed: Vec<Failure<'_>> = failures
        .iter()
        .map(|(row, error)| Failure {
            recipient: &row.recipient,
            reply: error,
        })
        .collect();
    // Recipients of one message can give up at different times, each with its own bounce.
    let unique = format!("{}.{}", first.file, first.id.0);
    let notice = Notice {
        hostname: &round.sending.hostname,
        sender,
        now: round.now,
        unique: &unique,
    };
    let bytes = bounce(&notice, &listed, &original)?;
    let message = NewMessage {
        bytes: &bytes,
        internal_date: round.now,
        flags: Flags::default(),
    };
    store.deliver(inbox, message)?;
    round.sending.changes.announce();
    tracing::info!(
        component = "queue",
        recipients = failures.len(),
        "bounced to sender"
    );
    Ok(true)
}

/// The INBOX of the account `sender` belongs to, if it is local.
fn local_inbox(
    store: &Store,
    sender: &Address,
) -> Result<Option<mailadmin_store::FolderId>, StoreError> {
    match store.find_account(sender)? {
        Some(account) => store.folder_id(account, "INBOX"),
        None => Ok(None),
    }
}
