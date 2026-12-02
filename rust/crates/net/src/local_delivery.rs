//! Inbound mail into local mailboxes: the glue between the SMTP session and the store.
//!
//! `250` is returned only after the store has the message durably. All blocking work (SQLite,
//! file syncs) runs off the async workers.

use std::io;
use std::net::IpAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mailadmin_auth::{Arrival, Verdict};
use mailadmin_core::Address;
use mailadmin_smtp::{
    Envelope, HeaderProblem, MOST_HOPS, Receipt, Reply, check_header_limits, forwarded, hops, stamp,
};
use mailadmin_store::{
    Flags, FolderId, Forwarding, NewMessage, NewOutbound, OutboundId, Store, StoreError,
};
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use crate::spool::{IN_MEMORY, Spool, SpoolDirectory};
use crate::submission::take_back;
use crate::{Changes, Delivery, Incoming, Judge};

/// Each check has its own time limit; this is only a last resort above their sum.
const CHECK_LIMIT: Duration = Duration::from_secs(90);

/// What inbound delivery needs to know about this server.
#[derive(Debug, Clone)]
pub struct DeliverySettings {
    /// The server's name, written into trace headers.
    pub hostname: String,
    /// The mailbox that answers for `postmaster@` and `abuse@`.
    pub postmaster: Address,
}

#[derive(Debug)]
struct Shared<J> {
    judge: J,
    store: Arc<Mutex<Store>>,
    changes: Changes,
    settings: DeliverySettings,
    spool: SpoolDirectory,
    /// Only one message too large for memory is loaded for processing at a time.
    large: Arc<Semaphore>,
    messages: AtomicU64,
}

/// Delivers accepted mail into the store: the Inbox, or Junk if `J` says so.
#[derive(Debug)]
pub struct LocalDelivery<J>(Arc<Shared<J>>);

/// Where delivery keeps mail and the files of messages still arriving.
#[derive(Debug)]
pub struct Storage<'a> {
    /// The open store.
    pub store: Arc<Mutex<Store>>,
    /// Where large messages are spooled while they arrive.
    pub spool_directory: &'a Path,
    /// Raised when a message has been stored.
    pub changes: Changes,
}

impl<J: Judge> LocalDelivery<J> {
    /// Delivery into `storage`, judged by `judge`.
    pub fn new(storage: Storage<'_>, settings: DeliverySettings, judge: J) -> io::Result<Self> {
        Ok(Self(Arc::new(Shared {
            judge,
            store: storage.store,
            changes: storage.changes,
            settings,
            spool: SpoolDirectory::create(storage.spool_directory)?,
            large: Arc::new(Semaphore::new(1)),
            messages: AtomicU64::new(0),
        })))
    }
}

impl<J: Judge> Delivery for LocalDelivery<J> {
    type Message = Receiving<J>;

    async fn recipient(&self, address: &str) -> Result<(), Reply> {
        let shared = Arc::clone(&self.0);
        let address = address.to_owned();
        let found = spawn_blocking(move || {
            let store = shared.store();
            let account = store.resolve_recipient(&address, &shared.settings.postmaster)?;
            // An address with a forwarding rule is ours even without a mailbox.
            Ok::<_, StoreError>(account.is_some() || store.forwarding_for(&address)?.is_some())
        });
        match found.await {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => Err(Reply::new(550, "5.1.1 no such user here")),
            Ok(Err(error)) => {
                tracing::error!(component = "smtp", %error, "recipient lookup failed");
                Err(try_later())
            }
            Err(_) => Err(try_later()),
        }
    }

    async fn begin(&self, envelope: Envelope, peer: IpAddr) -> Receiving<J> {
        Receiving {
            shared: Arc::clone(&self.0),
            envelope,
            peer,
            spool: Spool::new(self.0.spool.clone()),
            failed: None,
        }
    }
}

/// One message on its way in.
#[derive(Debug)]
pub struct Receiving<J> {
    shared: Arc<Shared<J>>,
    envelope: Envelope,
    peer: IpAddr,
    spool: Spool,
    failed: Option<io::Error>,
}

impl<J: Judge> Incoming for Receiving<J> {
    async fn write(&mut self, data: Vec<u8>) {
        // Writes go to the page cache; the sync that makes mail durable happens in `finish`.
        if self.failed.is_none() {
            self.failed = self.spool.write(&data).err();
        }
    }

    async fn finish(self) -> Reply {
        let shared = Arc::clone(&self.shared);
        let _turn = if self.spool.len() > IN_MEMORY {
            // The semaphore is never closed.
            Arc::clone(&shared.large).acquire_owned().await.ok()
        } else {
            None
        };
        if let Some(error) = self.failed {
            return not_stored(&error.into());
        }
        let Self {
            envelope,
            peer,
            spool,
            ..
        } = self;
        let bytes = match spawn_blocking(move || spool.into_bytes()).await {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(error)) => return not_stored(&error.into()),
            Err(_) => return try_later(),
        };
        // Before anything parses it: parsing costs memory and time for every header.
        if let Err(problem) = check_header_limits(&bytes) {
            return refusal(problem);
        }
        let verdict = shared.verdict(&envelope, peer, &bytes).await;
        let message = Message {
            envelope,
            peer,
            bytes,
            verdict,
        };
        spawn_blocking(move || {
            shared
                .try_store(&message)
                .unwrap_or_else(|error| not_stored(&error))
        })
        .await
        .unwrap_or_else(|_| try_later())
    }
}

/// A message that has arrived and been judged.
struct Message {
    envelope: Envelope,
    peer: IpAddr,
    bytes: Vec<u8>,
    verdict: Option<Verdict>,
}

impl<J: Judge> Shared<J> {
    /// `None` if the checks did not finish in time; such a message is not held against anyone.
    async fn verdict(&self, envelope: &Envelope, peer: IpAddr, bytes: &[u8]) -> Option<Verdict> {
        let arrival = Arrival {
            peer,
            helo: &envelope.helo,
            sender: envelope.sender.as_deref(),
            message: bytes,
        };
        let verdict = timeout(CHECK_LIMIT, self.judge.judge(arrival)).await;
        if verdict.is_err() {
            tracing::warn!(component = "smtp", "sender checks timed out");
        }
        verdict.ok()
    }

    fn try_store(&self, message: &Message) -> Result<Reply, StoreError> {
        let now = unix_time();
        let number = self.messages.fetch_add(1, Ordering::Relaxed);
        let id = format!("{now:x}-{number:x}");
        let receipt = Receipt {
            hostname: &self.settings.hostname,
            envelope: &message.envelope,
            peer: message.peer,
            id: &id,
            now,
        };
        let results = message.verdict.as_ref().map(|v| v.header.as_str());
        let stamped = match stamp(&message.bytes, receipt, results) {
            Ok(stamped) => stamped,
            Err(problem) => return Ok(refusal(problem)),
        };
        let junk = message.verdict.as_ref().is_some_and(|v| v.junk);
        let folder = Destination {
            name: if junk { "Junk" } else { "INBOX" },
            postmaster: &self.settings.postmaster,
        };
        // Junk spends the relay's reputation; a bounce (null sender) of our own forward would
        // only come round again; a third hop is a loop. None of them is forwarded.
        let looped = hops(&stamped) >= MOST_HOPS;
        let may_forward = !junk && !looped && message.envelope.sender.is_some();
        let mut store = self.store();
        let Some(plan) = folder.plan(&store, &message.envelope, may_forward)? else {
            // An account went away after RCPT; the retry will be told which.
            return Ok(try_later());
        };
        if plan.folders.is_empty() && plan.forwards.is_empty() {
            if looped {
                return Ok(Reply::new(554, "5.4.6 forwarding loop detected"));
            }
            tracing::info!(
                component = "smtp",
                junk,
                "not forwarded and no mailbox: dropped"
            );
            return Ok(Reply::new(250, &format!("2.0.0 accepted as {id}")));
        }
        let queued = queue_forwards(&mut store, &plan.forwards, &stamped, now)?;
        if !plan.folders.is_empty() {
            let copy = NewMessage {
                bytes: &stamped,
                internal_date: now,
                flags: Flags::default(),
            };
            if let Err(error) = store.deliver_copies(&plan.folders, copy) {
                take_back(&mut store, queued);
                return Err(error);
            }
        }
        drop(store);
        self.changes.announce();
        // No addresses in the log (07-SECURITY).
        let reason = message.verdict.as_ref().and_then(|v| v.reason);
        let forwarded = plan.forwards.len();
        tracing::info!(
            component = "smtp",
            junk,
            reason,
            forwarded,
            "message stored"
        );
        Ok(Reply::new(250, &format!("2.0.0 stored as {id}")))
    }
}

pub(crate) fn not_stored(error: &StoreError) -> Reply {
    tracing::error!(component = "smtp", %error, "message was not stored");
    if error.is_out_of_space() {
        Reply::new(452, "4.3.1 mail system full")
    } else {
        try_later()
    }
}

impl<J> Shared<J> {
    fn store(&self) -> MutexGuard<'_, Store> {
        // The store's own transactions keep it consistent if a holder panicked.
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Where one message goes: folders of local accounts, and forwarding rules.
struct Plan {
    folders: Vec<FolderId>,
    forwards: Vec<Forwarding>,
}

/// The folder mail goes to in each receiving account.
struct Destination<'a> {
    name: &'static str,
    postmaster: &'a Address,
}

impl Destination<'_> {
    /// One folder per account however many of its addresses were named, and each rule once;
    /// `None` if a recipient is no longer ours, because `250` promises delivery to all.
    /// When the message may not be forwarded it stays in the mailbox (Junk for junk), if the
    /// address has one.
    fn plan(
        &self,
        store: &Store,
        envelope: &Envelope,
        may_forward: bool,
    ) -> Result<Option<Plan>, StoreError> {
        let mut plan = Plan {
            folders: Vec::new(),
            forwards: Vec::new(),
        };
        for recipient in &envelope.recipients {
            let rule = store.forwarding_for(recipient)?;
            let account = store.resolve_recipient(recipient, self.postmaster)?;
            let keeps_copy = rule
                .as_ref()
                .is_none_or(|rule| rule.keep_local || !may_forward);
            if rule.is_none() && account.is_none() {
                return Ok(None);
            }
            if let Some(rule) = rule.filter(|rule| may_forward && !plan.forwards.contains(rule)) {
                plan.forwards.push(rule);
            }
            let Some(account) = account.filter(|_| keeps_copy) else {
                continue;
            };
            let Some(folder) = store.folder_id(account, self.name)? else {
                return Ok(None);
            };
            if !plan.folders.contains(&folder) {
                plan.folders.push(folder);
            }
        }
        Ok(Some(plan))
    }
}

/// Queues one rewritten copy per rule, sent in the name of the forwarding address.
fn queue_forwards(
    store: &mut Store,
    forwards: &[Forwarding],
    message: &[u8],
    now: i64,
) -> Result<Vec<OutboundId>, StoreError> {
    let mut queued = Vec::new();
    for rule in forwards {
        let bytes = forwarded(message, rule.address.as_str());
        let outbound = NewOutbound {
            bytes: &bytes,
            sender: Some(&rule.address),
            recipients: std::slice::from_ref(&rule.destination),
        };
        match store.enqueue_forward(outbound, now) {
            Ok(ids) => queued.extend(ids),
            Err(error) => {
                take_back(store, queued);
                return Err(error);
            }
        }
    }
    Ok(queued)
}

pub(crate) fn refusal(problem: HeaderProblem) -> Reply {
    match problem {
        HeaderProblem::TooLarge => Reply::new(552, "5.3.4 header section too large"),
        HeaderProblem::Loop => Reply::new(554, "5.4.6 mail loop detected"),
    }
}

pub(crate) fn try_later() -> Reply {
    Reply::new(451, "4.3.0 try again later")
}

pub(crate) fn unix_time() -> i64 {
    let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH);
    let seconds = since_epoch.map_or(0, |elapsed| elapsed.as_secs());
    i64::try_from(seconds).unwrap_or(i64::MAX)
}
