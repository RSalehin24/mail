//! Mail signed-in users send on port 587 (03-PROTOCOLS section 2): checked, completed, then
//! put into local mailboxes or the outbound queue before `250`. The client never waits for
//! the relay.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mailadmin_core::Address;
use mailadmin_smtp::{
    Completion, Credentials, Envelope, Limits, Reply, check_header_limits, completed, written_by,
};
use mailadmin_store::{Flags, FolderId, NewMessage, NewOutbound, OutboundId, Store, StoreError};
use tokio::task::spawn_blocking;

use crate::imap_accounts::Refusal;
use crate::local_delivery::{not_stored, refusal, try_later, unix_time};
use crate::sending_rate::{RateLimits, SendingRate};
use crate::spool::{Spool, SpoolDirectory};
use crate::{Changes, Delivery, Incoming, SignIn, Storage};

/// What submission needs to know about this server.
#[derive(Debug, Clone)]
pub struct SubmissionSettings {
    /// The server's name, for new `Message-ID`s.
    pub hostname: String,
    /// The mailbox that answers for `postmaster@` and `abuse@`.
    pub postmaster: Address,
    /// Messages each account may send.
    pub rate: RateLimits,
}

#[derive(Debug)]
struct Shared {
    store: Arc<Mutex<Store>>,
    sign_in: SignIn,
    changes: Changes,
    settings: SubmissionSettings,
    spool: SpoolDirectory,
    rate: Mutex<SendingRate>,
    messages: AtomicU64,
}

/// Takes in what signed-in users send.
#[derive(Debug, Clone)]
pub struct Submission(Arc<Shared>);

impl Submission {
    /// Submission into `storage`, signing in with `sign_in`.
    pub fn new(
        storage: Storage<'_>,
        sign_in: SignIn,
        settings: SubmissionSettings,
    ) -> std::io::Result<Self> {
        Ok(Self(Arc::new(Shared {
            store: storage.store,
            sign_in,
            changes: storage.changes,
            rate: Mutex::new(SendingRate::new(settings.rate)),
            settings,
            spool: SpoolDirectory::create(storage.spool_directory)?,
            messages: AtomicU64::new(0),
        })))
    }
}

/// The largest message submission takes (port 587's `SIZE`).
#[must_use]
pub fn largest_message() -> usize {
    Limits::default().message_size
}

/// Whether a CR comes without the LF after it, or an LF without the CR before it.
fn has_bare_line_ending(bytes: &[u8]) -> bool {
    bytes.iter().enumerate().any(|(place, &byte)| match byte {
        b'\r' => bytes.get(place + 1) != Some(&b'\n'),
        b'\n' => place == 0 || bytes.get(place - 1) != Some(&b'\r'),
        _ => false,
    })
}

impl Submission {
    /// The webmail's way in (R9 10.4): a message the webmail composed for `account`, with the
    /// same recipient checks, `From` check, sending rate and storing as port 587. Blocking
    /// (store and disk). A message without `Date` or `Message-ID` is completed as on 587.
    pub fn submit(
        &self,
        account: &Address,
        recipients: &[String],
        bytes: &[u8],
    ) -> Result<(), Reply> {
        let limits = Limits::default();
        if recipients.is_empty() || recipients.len() > limits.recipients {
            return Err(Reply::new(452, "4.5.3 too many recipients"));
        }
        if bytes.len() > limits.message_size {
            return Err(Reply::new(552, "5.3.4 message too big"));
        }
        // Port 587's framing refuses these; a bare CR could end the data early at the relay.
        if has_bare_line_ending(bytes) {
            return Err(Reply::new(554, "5.6.0 bare CR or LF in the message"));
        }
        for recipient in recipients {
            check_recipient(&lock(&self.0.store), recipient, &self.0.settings)?;
        }
        let envelope = Envelope {
            helo: self.0.settings.hostname.clone(),
            sender: Some(account.as_str().to_owned()),
            recipients: recipients.to_vec(),
            tls: true,
            account: Some(account.as_str().to_owned()),
        };
        match self.0.accept(&envelope, bytes) {
            reply if reply.code() == 250 => Ok(()),
            reply => Err(reply),
        }
    }
}

impl Delivery for Submission {
    type Message = Submitting;

    async fn authenticate(&self, credentials: Credentials, peer: IpAddr) -> Result<String, Reply> {
        let address = Address::parse(&credentials.user).ok();
        let checked = self
            .0
            .sign_in
            .check((address.clone(), credentials.password), peer)
            .await;
        match (checked, address) {
            (Ok(_slot), Some(address)) => Ok(address.as_str().to_owned()),
            (Err(Refusal::Wait | Refusal::Busy | Refusal::Unavailable), _) => {
                Err(Reply::new(454, "4.7.0 try again later"))
            }
            _ => Err(Reply::new(535, "5.7.8 authentication failed")),
        }
    }

    async fn recipient(&self, address: &str) -> Result<(), Reply> {
        let shared = Arc::clone(&self.0);
        let address = address.to_owned();
        spawn_blocking(move || check_recipient(&lock(&shared.store), &address, &shared.settings))
            .await
            .unwrap_or_else(|_| Err(try_later()))
    }

    async fn begin(&self, envelope: Envelope, _peer: IpAddr) -> Submitting {
        Submitting {
            shared: Arc::clone(&self.0),
            envelope,
            spool: Spool::new(self.0.spool.clone()),
            failed: None,
        }
    }
}

/// Any outside address is accepted; one of our domains must name a mailbox or a forwarding
/// rule that exists, so that a typo is refused now rather than bounced later.
fn check_recipient(
    store: &Store,
    address: &str,
    settings: &SubmissionSettings,
) -> Result<(), Reply> {
    let lookup = || -> Result<Result<(), Reply>, StoreError> {
        let Ok(parsed) = Address::parse(address) else {
            return Ok(Err(Reply::new(553, "5.1.3 bad recipient address")));
        };
        if store
            .resolve_recipient(address, &settings.postmaster)?
            .is_some()
            || store.forwarding_for(address)?.is_some()
        {
            return Ok(Ok(()));
        }
        if store.has_domain(parsed.domain())? {
            return Ok(Err(Reply::new(550, "5.1.1 no such user here")));
        }
        Ok(Ok(()))
    };
    lookup().unwrap_or_else(|error| {
        tracing::error!(component = "submission", %error, "recipient lookup failed");
        Err(try_later())
    })
}

/// One message on its way in.
#[derive(Debug)]
pub struct Submitting {
    shared: Arc<Shared>,
    envelope: Envelope,
    spool: Spool,
    failed: Option<std::io::Error>,
}

impl Incoming for Submitting {
    async fn write(&mut self, data: Vec<u8>) {
        if self.failed.is_none() {
            self.failed = self.spool.write(&data).err();
        }
    }

    async fn finish(self) -> Reply {
        if let Some(error) = self.failed {
            return not_stored(&error.into());
        }
        let Self {
            shared,
            envelope,
            spool,
            ..
        } = self;
        spawn_blocking(move || match spool.into_bytes() {
            Ok(bytes) => shared.accept(&envelope, &bytes),
            Err(error) => not_stored(&error.into()),
        })
        .await
        .unwrap_or_else(|_| try_later())
    }
}

impl Shared {
    /// The checks, then storing; `250` only once every recipient's copy is durable.
    fn accept(&self, envelope: &Envelope, bytes: &[u8]) -> Reply {
        let Some(account) = envelope.account.as_deref() else {
            return Reply::new(530, "5.7.0 authentication required");
        };
        if let Err(problem) = check_header_limits(bytes) {
            return refusal(problem);
        }
        if !written_by(bytes, account) {
            return Reply::new(553, "5.7.1 the From header must be your address");
        }
        let now = unix_time();
        let recipients = envelope.recipients.len();
        if !lock(&self.rate).take(account, now, recipients) {
            return Reply::new(450, "4.7.1 sending limit reached, try again later");
        }
        let number = self.messages.fetch_add(1, Ordering::Relaxed);
        let unique = format!("{now:x}.{number:x}");
        let completion = Completion {
            hostname: &self.settings.hostname,
            now,
            unique: &unique,
        };
        let message = completed(bytes, completion);
        let stored = self.store_message(envelope, &message, now);
        if !matches!(&stored, Ok(reply) if reply.code() == 250) {
            lock(&self.rate).give_back(account, now, recipients);
        }
        stored.unwrap_or_else(|error| not_stored(&error))
    }

    /// Copies for local mailboxes, one queued message for everyone else.
    fn store_message(
        &self,
        envelope: &Envelope,
        message: &[u8],
        now: i64,
    ) -> Result<Reply, StoreError> {
        let mut store = lock(&self.store);
        let Some(Recipients { local, outside }) =
            split_recipients(&store, envelope, &self.settings)?
        else {
            return Ok(try_later());
        };
        let queued = if outside.is_empty() {
            Vec::new()
        } else {
            let sender = envelope
                .account
                .as_deref()
                .and_then(|text| Address::parse(text).ok());
            let queued = NewOutbound {
                bytes: message,
                sender: sender.as_ref(),
                recipients: &outside,
            };
            store.enqueue(queued, now)?
        };
        if !local.is_empty() {
            let copy = NewMessage {
                bytes: message,
                internal_date: now,
                flags: Flags::default(),
            };
            if let Err(error) = store.deliver_copies(&local, copy) {
                // All or nothing before 250: a retry must not send the outside copy twice.
                take_back(&mut store, queued);
                return Err(error);
            }
            drop(store);
            self.changes.announce();
        }
        // No addresses in the log (07-SECURITY).
        tracing::info!(
            component = "submission",
            local = local.len(),
            outside = outside.len(),
            "message accepted"
        );
        Ok(Reply::new(250, &format!("2.0.0 queued as {now:x}")))
    }
}

/// The INBOX of each local recipient and the outside addresses; `None` if a local mailbox
/// went away since `RCPT`, since `250` promises delivery to all.
fn split_recipients(
    store: &Store,
    envelope: &Envelope,
    settings: &SubmissionSettings,
) -> Result<Option<Recipients>, StoreError> {
    let (mut local, mut outside) = (Vec::new(), Vec::new());
    for recipient in &envelope.recipients {
        let Ok(address) = Address::parse(recipient) else {
            return Ok(None);
        };
        // The user's own mail needs no rewriting: the rule's destination simply joins in.
        let rule = store.forwarding_for(recipient)?;
        let keeps_copy = rule.as_ref().is_none_or(|rule| rule.keep_local);
        if let Some(rule) = rule
            .as_ref()
            .filter(|rule| !outside.contains(&rule.destination))
        {
            outside.push(rule.destination.clone());
        }
        match store.resolve_recipient(recipient, &settings.postmaster)? {
            Some(account) if keeps_copy => {
                let Some(inbox) = store.folder_id(account, "INBOX")? else {
                    return Ok(None);
                };
                if !local.contains(&inbox) {
                    local.push(inbox);
                }
            }
            Some(_) => {}
            None if rule.is_some() => {}
            None if store.has_domain(address.domain())? => return Ok(None),
            None if outside.contains(&address) => {}
            None => outside.push(address),
        }
    }
    Ok(Some(Recipients { local, outside }))
}

/// Where a submitted message goes.
struct Recipients {
    /// The INBOX of each local account named.
    local: Vec<FolderId>,
    /// Everyone else, through the relay.
    outside: Vec<Address>,
}

/// Takes queued recipients off again after the message as a whole failed.
pub(crate) fn take_back(store: &mut Store, queued: Vec<OutboundId>) {
    for id in queued {
        if let Err(error) = store.dequeue(id) {
            tracing::error!(component = "submission", %error, "a queued copy was left behind");
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // The guarded values stay consistent if a holder panicked.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
