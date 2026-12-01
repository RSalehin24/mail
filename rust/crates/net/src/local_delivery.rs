//! Inbound mail into local mailboxes: the glue between the SMTP session and the store.
//!
//! `250` is returned only after the store has the message durably. All blocking work (SQLite,
//! file syncs) runs off the async workers.

use std::io;
use std::net::IpAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use mailadmin_core::Address;
use mailadmin_smtp::{Envelope, Reply};
use mailadmin_store::{Flags, FolderId, NewMessage, Store, StoreError};
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;

use crate::spool::{IN_MEMORY, Spool, SpoolDirectory};
use crate::trace::{HeaderProblem, Receipt, stamp};
use crate::{Delivery, Incoming};

/// What inbound delivery needs to know about this server.
#[derive(Debug, Clone)]
pub struct DeliverySettings {
    /// The server's name, written into trace headers.
    pub hostname: String,
    /// The mailbox that answers for `postmaster@` and `abuse@`.
    pub postmaster: Address,
}

#[derive(Debug)]
struct Shared {
    store: Arc<Mutex<Store>>,
    settings: DeliverySettings,
    spool: SpoolDirectory,
    /// Only one message too large for memory is loaded for processing at a time.
    large: Semaphore,
    messages: AtomicU64,
}

/// Delivers accepted mail into the store.
#[derive(Debug, Clone)]
pub struct LocalDelivery(Arc<Shared>);

impl LocalDelivery {
    /// Delivery into `store`, spooling large messages below `spool_directory`.
    pub fn new(
        store: Arc<Mutex<Store>>,
        settings: DeliverySettings,
        spool_directory: &Path,
    ) -> io::Result<Self> {
        Ok(Self(Arc::new(Shared {
            store,
            settings,
            spool: SpoolDirectory::create(spool_directory)?,
            large: Semaphore::new(1),
            messages: AtomicU64::new(0),
        })))
    }
}

impl Delivery for LocalDelivery {
    type Message = Receiving;

    async fn recipient(&self, address: &str) -> Result<(), Reply> {
        let shared = Arc::clone(&self.0);
        let address = address.to_owned();
        let found = spawn_blocking(move || {
            shared
                .store()
                .resolve_recipient(&address, &shared.settings.postmaster)
        });
        match found.await {
            Ok(Ok(Some(_))) => Ok(()),
            Ok(Ok(None)) => Err(Reply::new(550, "5.1.1 no such user here")),
            Ok(Err(error)) => {
                tracing::error!(component = "smtp", %error, "recipient lookup failed");
                Err(try_later())
            }
            Err(_) => Err(try_later()),
        }
    }

    async fn begin(&self, envelope: Envelope, peer: IpAddr) -> Receiving {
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
pub struct Receiving {
    shared: Arc<Shared>,
    envelope: Envelope,
    peer: IpAddr,
    spool: Spool,
    failed: Option<io::Error>,
}

impl Incoming for Receiving {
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
            shared.large.acquire().await.ok()
        } else {
            None
        };
        spawn_blocking(move || self.store_message())
            .await
            .unwrap_or_else(|_| try_later())
    }
}

impl Receiving {
    fn store_message(self) -> Reply {
        self.try_store().unwrap_or_else(|error| {
            tracing::error!(component = "smtp", %error, "message was not stored");
            if error.is_out_of_space() {
                Reply::new(452, "4.3.1 mail system full")
            } else {
                try_later()
            }
        })
    }

    fn try_store(self) -> Result<Reply, StoreError> {
        if let Some(error) = self.failed {
            return Err(error.into());
        }
        let bytes = self.spool.into_bytes()?;
        let shared = &self.shared;
        let now = unix_time();
        let number = shared.messages.fetch_add(1, Ordering::Relaxed);
        let id = format!("{now:x}-{number:x}");
        let receipt = Receipt {
            hostname: &shared.settings.hostname,
            envelope: &self.envelope,
            peer: self.peer,
            id: &id,
            now,
        };
        let message = match stamp(&bytes, receipt, None) {
            Ok(message) => message,
            Err(problem) => return Ok(refusal(problem)),
        };
        let mut store = shared.store();
        let folders = inboxes(&store, &self.envelope, &shared.settings.postmaster)?;
        if folders.is_empty() {
            // The accounts went away after RCPT; the retry will be told so.
            return Ok(try_later());
        }
        store.deliver_copies(
            &folders,
            NewMessage {
                bytes: &message,
                internal_date: now,
                flags: Flags::default(),
            },
        )?;
        Ok(Reply::new(250, &format!("2.0.0 stored as {id}")))
    }
}

impl Shared {
    fn store(&self) -> MutexGuard<'_, Store> {
        // The store's own transactions keep it consistent if a holder panicked.
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One inbox per receiving account, however many of its addresses were named.
fn inboxes(
    store: &Store,
    envelope: &Envelope,
    postmaster: &Address,
) -> Result<Vec<FolderId>, StoreError> {
    let mut folders = Vec::new();
    for recipient in &envelope.recipients {
        let Some(account) = store.resolve_recipient(recipient, postmaster)? else {
            continue;
        };
        let inbox = store.folder_id(account, "INBOX")?;
        match inbox {
            Some(inbox) if !folders.contains(&inbox) => folders.push(inbox),
            _ => {}
        }
    }
    Ok(folders)
}

fn refusal(problem: HeaderProblem) -> Reply {
    match problem {
        HeaderProblem::TooLarge => Reply::new(552, "5.3.4 header section too large"),
        HeaderProblem::Loop => Reply::new(554, "5.4.6 mail loop detected"),
    }
}

fn try_later() -> Reply {
    Reply::new(451, "4.3.0 try again later")
}

fn unix_time() -> i64 {
    let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH);
    let seconds = since_epoch.map_or(0, |elapsed| elapsed.as_secs());
    i64::try_from(seconds).unwrap_or(i64::MAX)
}
