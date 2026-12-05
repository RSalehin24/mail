//! The webmail's work (R9 10.4, 11-PRODUCT 4a): mailbox users sign in with their address and
//! password (the mail listeners' check and throttle) and get a session of their own; then
//! they read their folders, lists, messages, attachments and labels, and change flags, move,
//! delete and label. Every message and folder is checked to be the signed-in account's.

mod compose;
mod html;
mod settings;

use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard};

use mail_parser::MessageParser;
use mailadmin_core::{Address, Secret};
use mailadmin_net::{Changes, Refusal, SignIn, Submission};
use mailadmin_store::{
    AccountId, Flags, FolderId, Listed, Page, Store, StoreError, Upload, WebmailSession,
};
use serde_json::{Value, json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};

use crate::SecretKeys;
use crate::mail_index::index_pending;
use crate::mailboxes::Mailboxes;
use crate::sign_in::random_token;

pub use compose::Composed;

const SESSION_PURPOSE: &str = "webmail-session";
const CSRF_PURPOSE: &str = "webmail-csrf";
/// A session ends after two hours without a request, and after twelve in any case.
const IDLE_SECONDS: i64 = 2 * 60 * 60;
const ABSOLUTE_SECONDS: i64 = 12 * 60 * 60;
/// Messages indexed before a list is read, so a fresh delivery shows at once.
const INDEX_BEFORE_LIST: i64 = 32;
const MAX_PAGE: i64 = 100;
const MAX_LABEL_LENGTH: usize = 64;
const TRASH: &str = "\\Trash";
/// Uploads not used within a day are cleared.
const UPLOAD_SECONDS: i64 = 24 * 60 * 60;
const MAX_UPLOAD_NAME: usize = 255;
const MAX_TYPE_PART: usize = 63;
const UPLOADS_AT_ONCE: usize = 2;

/// Why a webmail request was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WebmailError {
    /// Wrong address or password.
    #[error("wrong address or password")]
    Wrong,
    /// Too many failed sign-ins; try later.
    #[error("too many attempts")]
    Wait,
    /// No valid session.
    #[error("not signed in")]
    NoSession,
    /// The message, folder or label is not the account's (or does not exist).
    #[error("not found")]
    NotFound,
    /// A value sent is not acceptable.
    #[error("invalid {0}")]
    Invalid(&'static str),
    /// A label of that name exists.
    #[error("label exists")]
    LabelExists,
    /// Sending was refused; the code names why (`recipient_refused`, `sending_limit`, ...).
    #[error("not sent: {0}")]
    NotSent(&'static str),
    /// The store, keys or the password check failed.
    #[error("internal error")]
    Internal,
}

impl From<StoreError> for WebmailError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::NotFound => Self::NotFound,
            StoreError::LabelExists => Self::LabelExists,
            _ => Self::Internal,
        }
    }
}

/// Which messages a list shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// One folder.
    Folder(i64),
    /// One label.
    Label(i64),
    /// A search over every folder.
    Search(String),
    /// Unread mail in every folder but Trash and Junk.
    Unread,
}

/// What the webmail shares with the rest of the server.
#[derive(Debug, Clone)]
pub struct WebmailParts {
    /// The mail store.
    pub store: Arc<Mutex<Store>>,
    /// Keys for session digests and CSRF tokens.
    pub keys: Arc<SecretKeys>,
    /// The mail listeners' password check and throttle.
    pub sign_in: SignIn,
    /// Password rules and hashing, shared with the dashboard's mailbox work.
    pub mailboxes: Mailboxes,
    /// Port 587's checks, rate and queue, for sending.
    pub submission: Submission,
    /// Raised after the webmail changes mail, so IMAP clients waiting in `IDLE` hear of it.
    pub changes: Changes,
    /// The server's name, for new `Message-ID`s.
    pub hostname: String,
    /// Becomes true when the server stops, which ends the live-update streams.
    pub stopping: watch::Receiver<bool>,
}

/// The webmail's work.
#[derive(Debug, Clone)]
pub struct Webmail {
    store: Arc<Mutex<Store>>,
    keys: Arc<SecretKeys>,
    sign_in: SignIn,
    mailboxes: Mailboxes,
    submission: Submission,
    changes: Changes,
    hostname: Arc<str>,
    stopping: watch::Receiver<bool>,
    /// Uploads arriving at once (each is held whole in memory on a small server).
    uploads: Arc<Semaphore>,
}

impl Webmail {
    /// Webmail over the parts it shares with the server.
    #[must_use]
    pub fn new(parts: WebmailParts) -> Self {
        Self {
            store: parts.store,
            keys: parts.keys,
            sign_in: parts.sign_in,
            mailboxes: parts.mailboxes,
            submission: parts.submission,
            changes: parts.changes,
            hostname: parts.hostname.into(),
            stopping: parts.stopping,
            uploads: Arc::new(Semaphore::new(UPLOADS_AT_ONCE)),
        }
    }

    /// Signs a mailbox user in; returns the session token (for the cookie) and its CSRF token.
    pub async fn login(
        &self,
        (address, password): (&str, Secret<String>),
        peer: IpAddr,
        now: i64,
    ) -> Result<(Secret<String>, String), WebmailError> {
        let address = Address::parse(address.trim()).ok();
        let account = self.check_password((address, password), peer).await?;
        self.open_session(account, now)
    }

    /// The account whose password `password` is (the mail listeners' check and throttle).
    async fn check_password(
        &self,
        (address, password): (Option<Address>, Secret<String>),
        peer: IpAddr,
    ) -> Result<AccountId, WebmailError> {
        self.sign_in
            .check_password((address, password), peer)
            .await
            .map_err(|refusal| match refusal {
                Refusal::Wrong => WebmailError::Wrong,
                Refusal::Wait | Refusal::Busy => WebmailError::Wait,
                Refusal::Unavailable => WebmailError::Internal,
            })
    }

    /// A new session for `account`: its token (for the cookie) and CSRF token.
    fn open_session(
        &self,
        account: AccountId,
        now: i64,
    ) -> Result<(Secret<String>, String), WebmailError> {
        let token = random_token().map_err(|_| WebmailError::Internal)?;
        let session = WebmailSession {
            account,
            last_activity: now,
            absolute_expiry: now + ABSOLUTE_SECONDS,
        };
        let mut store = self.lock()?;
        // Sessions nobody came back to are cleared here, so their rows do not pile up.
        store.end_stale_webmail_sessions(now, now - IDLE_SECONDS)?;
        store.create_webmail_session(&self.digest(&token), &session, now)?;
        drop(store);
        let csrf = self.csrf_token(&token);
        Ok((token, csrf))
    }

    /// Hears every change to mail on the server, for the live updates.
    #[must_use]
    pub fn listen(&self) -> watch::Receiver<()> {
        self.changes.listen()
    }

    /// Becomes true when the server stops.
    #[must_use]
    pub fn stopping(&self) -> watch::Receiver<bool> {
        self.stopping.clone()
    }

    /// What a live-update stream watches: `None` once the session has ended (logout, a new
    /// password, idle or old), else the account's mail fingerprint. Not counted as activity,
    /// so an open page alone does not keep a session alive.
    pub fn stream_state(
        &self,
        (token, account): (&Secret<String>, AccountId),
        now: i64,
    ) -> Result<Option<String>, WebmailError> {
        let store = self.lock()?;
        let live = store
            .webmail_session(&self.digest(token))?
            .is_some_and(|session| {
                session.account == account
                    && now - session.last_activity <= IDLE_SECONDS
                    && now < session.absolute_expiry
            });
        if !live {
            return Ok(None);
        }
        Ok(Some(store.mail_fingerprint(account)?))
    }

    /// One of the upload slots, if one is free; held while the upload's body arrives.
    #[must_use]
    pub fn upload_slot(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.uploads).try_acquire_owned().ok()
    }

    /// The address of the signed-in account.
    pub fn address(&self, account: AccountId) -> Result<String, WebmailError> {
        self.lock()?
            .account_address(account)?
            .ok_or(WebmailError::NoSession)
    }

    /// The account of a live session, which counts as activity.
    pub fn session(&self, token: &Secret<String>, now: i64) -> Result<AccountId, WebmailError> {
        let digest = self.digest(token);
        let mut store = self.lock()?;
        let session = store
            .webmail_session(&digest)?
            .ok_or(WebmailError::NoSession)?;
        if now - session.last_activity > IDLE_SECONDS || now >= session.absolute_expiry {
            store.end_webmail_session(&digest)?;
            return Err(WebmailError::NoSession);
        }
        store.touch_webmail_session(&digest, now)?;
        Ok(session.account)
    }

    /// The CSRF token of a session.
    #[must_use]
    pub fn csrf_token(&self, token: &Secret<String>) -> String {
        self.keys.digest(token.expose(), CSRF_PURPOSE)
    }

    /// Whether `offered` is the CSRF token of `token`, compared in constant time.
    #[must_use]
    pub fn csrf_matches(&self, token: &Secret<String>, offered: &str) -> bool {
        self.keys.matches(token.expose(), offered, CSRF_PURPOSE)
    }

    /// Ends a session.
    pub fn logout(&self, token: &Secret<String>) -> Result<(), WebmailError> {
        Ok(self.lock()?.end_webmail_session(&self.digest(token))?)
    }

    /// The account's folders with their counts, and its labels.
    pub fn mailbox(&self, account: AccountId) -> Result<Value, WebmailError> {
        let store = self.lock()?;
        let counts = store.folder_counts(account)?;
        let folders: Vec<Value> = store
            .folders(account)?
            .into_iter()
            .map(|folder| {
                let count = counts.iter().find(|counts| counts.folder == folder.id);
                json!({
                    "id": folder.id.0, "name": folder.name, "special": folder.special_use,
                    "unread": count.map_or(0, |count| count.unread),
                    "total": count.map_or(0, |count| count.total),
                })
            })
            .collect();
        let senders = store.label_senders(account)?;
        let labels: Vec<Value> = store
            .labels(account)?
            .into_iter()
            .map(|(id, name)| {
                let own: Vec<&str> = senders
                    .iter()
                    .filter(|(label, _)| *label == id)
                    .map(|(_, address)| address.as_str())
                    .collect();
                json!({ "id": id, "name": name, "senders": own })
            })
            .collect();
        Ok(json!({ "folders": folders, "labels": labels }))
    }

    /// One page of a folder, a label or a search, newest first.
    pub fn list(
        &self,
        account: AccountId,
        source: &Source,
        (offset, limit): (i64, i64),
    ) -> Result<Value, WebmailError> {
        if offset < 0 || !(1..=MAX_PAGE).contains(&limit) {
            return Err(WebmailError::Invalid("page"));
        }
        index_pending(&self.store, INDEX_BEFORE_LIST).map_err(|_| WebmailError::Internal)?;
        let store = self.lock()?;
        let page = match source {
            Source::Folder(folder) => {
                owned_folder(&store, account, *folder)?;
                store.folder_page(FolderId(*folder), (offset, limit))?
            }
            Source::Label(label) => {
                if !store.labels(account)?.iter().any(|(id, _)| id == label) {
                    return Err(WebmailError::NotFound);
                }
                store.label_page((account, *label), (offset, limit))?
            }
            Source::Search(query) => store.search_page(account, query, (offset, limit))?,
            Source::Unread => store.unread_page(account, (offset, limit))?,
        };
        Ok(page_json(&page))
    }

    /// The account's messages in the conversation of message `id`, oldest first.
    pub fn conversation(&self, account: AccountId, id: i64) -> Result<Value, WebmailError> {
        index_pending(&self.store, INDEX_BEFORE_LIST).map_err(|_| WebmailError::Internal)?;
        let items = self.lock()?.conversation(account, id)?;
        Ok(json!({ "items": items.iter().map(listed_json).collect::<Vec<_>>() }))
    }

    /// One message: headers, text, attachments, flags and labels.
    pub fn message(&self, account: AccountId, id: i64) -> Result<Value, WebmailError> {
        let (bytes, stored, labels) = {
            let store = self.lock()?;
            let (folder, uid) = owned_message(&store, account, id)?;
            let stored = store.message(folder, uid)?.ok_or(WebmailError::NotFound)?;
            (store.read(folder, uid)?, stored, store.message_labels(id)?)
        };
        let flags = stored.flags;
        let message = MessageParser::new()
            .parse(&bytes)
            .ok_or(WebmailError::Invalid("message"))?;
        let addresses = |list: Option<mail_parser::AddressList<'_>>| -> Vec<Value> {
            list.map(|list| {
                list.mailboxes()
                    .map(|mailbox| json!({ "name": mailbox.name(), "address": mailbox.address() }))
                    .collect()
            })
            .unwrap_or_default()
        };
        let attachments: Vec<Value> = message
            .attachments()
            .enumerate()
            .map(|(index, part)| {
                json!({
                    "index": index,
                    "name": part.attachment_name().unwrap_or("attachment"),
                    "type": content_type(&part),
                    "size": part.decoded_len(),
                    // Shown in the HTML itself (named by `cid:`), not offered again as a file.
                    "inline": part.content_id().is_some() && content_type(&part).starts_with("image/"),
                })
            })
            .collect();
        Ok(json!({
            "id": id,
            "from": addresses(message.from()),
            "to": addresses(message.to()),
            "cc": addresses(message.cc()),
            "bcc": addresses(message.bcc()),
            "reply_to": addresses(message.reply_to()),
            "subject": message.subject().unwrap_or_default(),
            "date": message.date().map(|date| date.to_timestamp()),
            "received": stored.internal_date,
            "message_id": message.message_id(),
            "text": message.text_bodies().collect::<Vec<_>>().join("\n"),
            "has_html": has_html(&message),
            "attachments": attachments,
            "seen": flags.contains(Flags::SEEN),
            "starred": flags.contains(Flags::FLAGGED),
            "labels": labels,
        }))
    }

    /// The message's HTML body, if it has one (served apart, under a strict content policy).
    pub fn html(&self, account: AccountId, id: i64) -> Result<Option<String>, WebmailError> {
        let bytes = self.read(account, id)?;
        let message = MessageParser::new()
            .parse(&bytes)
            .ok_or(WebmailError::Invalid("message"))?;
        if !has_html(&message) {
            return Ok(None);
        }
        let body = message.html_bodies().collect::<Vec<_>>().join("\n");
        let images: Vec<html::Inline> = message
            .parts()
            .filter_map(|part| {
                let id = part
                    .content_id()?
                    .trim()
                    .trim_start_matches('<')
                    .trim_end_matches('>');
                Some(html::Inline {
                    id: id.to_owned(),
                    content_type: content_type(&part),
                    bytes: part.decoded().into_owned(),
                })
            })
            .collect();
        Ok(Some(html::framed(&html::with_inline_images(
            &body, &images,
        ))))
    }

    /// Attachment `index` of the message: its name, type and bytes.
    pub fn attachment(
        &self,
        account: AccountId,
        (id, index): (i64, usize),
    ) -> Result<(String, String, Vec<u8>), WebmailError> {
        let bytes = self.read(account, id)?;
        let message = MessageParser::new()
            .parse(&bytes)
            .ok_or(WebmailError::Invalid("message"))?;
        let part = message
            .attachments()
            .nth(index)
            .ok_or(WebmailError::NotFound)?;
        Ok((
            part.attachment_name().unwrap_or("attachment").to_owned(),
            content_type(&part),
            part.decoded().into_owned(),
        ))
    }

    /// Marks a message read or unread, starred or not.
    pub fn set_flags(
        &self,
        account: AccountId,
        id: i64,
        (seen, starred): (Option<bool>, Option<bool>),
    ) -> Result<(), WebmailError> {
        let mut store = self.lock()?;
        let (folder, uid) = owned_message(&store, account, id)?;
        let mut flags = store
            .message(folder, uid)?
            .ok_or(WebmailError::NotFound)?
            .flags;
        for (wanted, flag) in [(seen, Flags::SEEN), (starred, Flags::FLAGGED)] {
            match wanted {
                Some(true) => flags = flags.with(flag),
                Some(false) => flags = Flags(flags.0 & !flag.0),
                None => {}
            }
        }
        store.set_flags(folder, uid, flags)?;
        self.announce();
        Ok(())
    }

    /// Moves a message to another of the account's folders.
    pub fn move_to(&self, account: AccountId, id: i64, folder: i64) -> Result<(), WebmailError> {
        let mut store = self.lock()?;
        let (from, uid) = owned_message(&store, account, id)?;
        owned_folder(&store, account, folder)?;
        if from.0 != folder {
            store.move_messages(from, &[uid], FolderId(folder))?;
        }
        self.announce();
        Ok(())
    }

    /// Deletes a message: into Trash, or for good when it is already there.
    pub fn delete(&self, account: AccountId, id: i64) -> Result<(), WebmailError> {
        let mut store = self.lock()?;
        let (from, uid) = owned_message(&store, account, id)?;
        let trash = store
            .folders(account)?
            .into_iter()
            .find(|folder| folder.special_use.as_deref() == Some(TRASH))
            .map(|folder| folder.id);
        match trash {
            Some(trash) if trash != from => {
                store.move_messages(from, &[uid], trash)?;
            }
            _ => store.remove(from, uid)?,
        }
        self.announce();
        Ok(())
    }

    /// Keeps a file the user attaches to mail not yet sent; returns its id. Uploads older
    /// than a day are cleared first; the account's uploads together stay under `limit` bytes.
    pub fn upload(
        &self,
        account: AccountId,
        (name, content_type): (&str, &str),
        (bytes, limit): (Vec<u8>, usize),
    ) -> Result<i64, WebmailError> {
        let upload = Upload {
            name: upload_name(name),
            content_type: upload_type(content_type)?,
            bytes,
        };
        let now = crate::http::now();
        let mut store = self.lock()?;
        store.remove_old_uploads(now - UPLOAD_SECONDS)?;
        let held = usize::try_from(store.uploaded_bytes(account)?).unwrap_or(usize::MAX);
        if held.saturating_add(upload.bytes.len()) > limit {
            return Err(WebmailError::Invalid("uploads_too_large"));
        }
        Ok(store.save_upload(account, &upload, now)?)
    }

    /// A new label for the account.
    pub fn create_label(&self, account: AccountId, name: &str) -> Result<i64, WebmailError> {
        let name = label_name(name)?;
        Ok(self.lock()?.create_label(account, &name)?)
    }

    /// Renames (`Some`) or deletes (`None`) one of the account's labels.
    pub fn change_label(
        &self,
        account: AccountId,
        label: i64,
        name: Option<&str>,
    ) -> Result<(), WebmailError> {
        let name = name.map(label_name).transpose()?;
        self.lock()?
            .change_label((account, label), name.as_deref())?;
        self.announce();
        Ok(())
    }

    /// Makes one of the account's labels take mail from `address` from now on, and labels the
    /// mail from it already there; returns how many messages took the label now.
    pub fn add_label_sender(
        &self,
        account: AccountId,
        (label, address): (i64, &str),
    ) -> Result<usize, WebmailError> {
        let address =
            Address::parse(address.trim()).map_err(|_| WebmailError::Invalid("recipient"))?;
        let labelled = self
            .lock()?
            .add_label_sender((account, label), address.as_str())?;
        self.announce();
        Ok(labelled)
    }

    /// Stops a label taking mail from `address` (mail already labelled keeps the label).
    pub fn remove_label_sender(
        &self,
        account: AccountId,
        (label, address): (i64, &str),
    ) -> Result<(), WebmailError> {
        Ok(self
            .lock()?
            .remove_label_sender((account, label), address.trim())?)
    }

    /// Puts a message under one of the account's labels, or takes it off.
    pub fn set_label(
        &self,
        account: AccountId,
        (id, label): (i64, i64),
        on: bool,
    ) -> Result<(), WebmailError> {
        self.lock()?.set_label((account, label), id, on)?;
        self.announce();
        Ok(())
    }

    fn read(&self, account: AccountId, id: i64) -> Result<Vec<u8>, WebmailError> {
        let store = self.lock()?;
        let (folder, uid) = owned_message(&store, account, id)?;
        Ok(store.read(folder, uid)?)
    }

    /// Tells IMAP clients waiting in `IDLE` (and the webmail's own live updates) that mail
    /// changed.
    fn announce(&self) {
        self.changes.announce();
    }

    fn digest(&self, token: &Secret<String>) -> String {
        self.keys.digest(token.expose(), SESSION_PURPOSE)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Store>, WebmailError> {
        self.store.lock().map_err(|_| WebmailError::Internal)
    }
}

/// The folder and UID of message `id`, if it is `account`'s.
fn owned_message(
    store: &Store,
    account: AccountId,
    id: i64,
) -> Result<(FolderId, mailadmin_store::Uid), WebmailError> {
    match store.message_place(id)? {
        Some((owner, folder, uid)) if owner == account => Ok((folder, uid)),
        _ => Err(WebmailError::NotFound),
    }
}

fn owned_folder(store: &Store, account: AccountId, folder: i64) -> Result<(), WebmailError> {
    if store
        .folders(account)?
        .iter()
        .any(|owned| owned.id.0 == folder)
    {
        Ok(())
    } else {
        Err(WebmailError::NotFound)
    }
}

/// A file name on one line, at most 255 characters; none given is `attachment`.
fn upload_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .take(MAX_UPLOAD_NAME)
        .collect();
    let name = name.trim();
    if name.is_empty() {
        "attachment".to_owned()
    } else {
        name.to_owned()
    }
}

/// A media type `type/subtype` of token characters; none given is opaque bytes.
pub(crate) fn upload_type(content_type: &str) -> Result<String, WebmailError> {
    let content_type = content_type.trim().to_ascii_lowercase();
    if content_type.is_empty() {
        return Ok("application/octet-stream".to_owned());
    }
    let token = |part: &str| {
        !part.is_empty()
            && part.len() <= MAX_TYPE_PART
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&byte))
    };
    match content_type.split_once('/') {
        Some((kind, subtype)) if token(kind) && token(subtype) => Ok(content_type),
        _ => Err(WebmailError::Invalid("upload_type")),
    }
}

/// A label name an IMAP keyword can carry: letters, digits, `-`, `_` and `.`.
fn label_name(name: &str) -> Result<String, WebmailError> {
    let name = name.trim();
    let usable = !name.is_empty()
        && name.len() <= MAX_LABEL_LENGTH
        && !name.starts_with('$')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte));
    if usable {
        Ok(name.to_owned())
    } else {
        Err(WebmailError::Invalid("label"))
    }
}

/// Whether the message has an HTML version of its own (a text-only message is shown as text).
fn has_html(message: &mail_parser::Message<'_>) -> bool {
    message
        .html_body()
        .any(|part| matches!(part.kind(), mail_parser::PartKind::Html))
}

fn content_type(part: &mail_parser::MessagePart<'_>) -> String {
    part.content_type()
        .map(|kind| match kind.subtype() {
            Some(subtype) => format!("{}/{subtype}", kind.ctype()),
            None => kind.ctype().to_owned(),
        })
        .unwrap_or_else(|| "application/octet-stream".to_owned())
        .to_ascii_lowercase()
}

fn page_json(page: &Page) -> Value {
    json!({ "total": page.total, "items": page.items.iter().map(listed_json).collect::<Vec<_>>() })
}

fn listed_json(listed: &Listed) -> Value {
    let index = listed.index.clone().unwrap_or_default();
    json!({
        "id": listed.id,
        "folder": listed.folder.0,
        "from": { "name": index.from_name, "address": index.from_address },
        "subject": index.subject,
        "date": if listed.index.is_some() { index.date } else { listed.internal_date },
        "snippet": index.snippet,
        "attachments": index.attachments,
        "seen": listed.flags.contains(Flags::SEEN),
        "starred": listed.flags.contains(Flags::FLAGGED),
        "size": listed.size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_names_stay_on_one_line_and_types_are_checked() {
        assert_eq!(upload_name("  "), "attachment");
        assert_eq!(upload_name("a\r\nb.txt"), "a  b.txt");
        assert_eq!(upload_name(&"x".repeat(300)).len(), MAX_UPLOAD_NAME);
        assert_eq!(upload_type(""), Ok("application/octet-stream".to_owned()));
        assert_eq!(upload_type("Image/PNG"), Ok("image/png".to_owned()));
        assert_eq!(
            upload_type("application/vnd.ms-excel"),
            Ok("application/vnd.ms-excel".to_owned())
        );
        for refused in [
            "text",
            "text/",
            "/plain",
            "text/plain; x=1",
            "text/pl ain\r\n",
        ] {
            assert_eq!(
                upload_type(refused),
                Err(WebmailError::Invalid("upload_type")),
                "{refused}"
            );
        }
    }
}
