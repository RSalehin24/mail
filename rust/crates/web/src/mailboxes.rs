//! Mailbox work for the dashboard (7.4): the input rules of the old `shared/validation.py` and
//! the blocking store calls. Passwords are hashed before the store is held.

use std::sync::{Arc, Mutex, MutexGuard};

use mailadmin_auth::PasswordHasher;
use mailadmin_core::{Address, Secret};
use mailadmin_store::{Mailbox, NewMailbox, Operation, Outcome, Store, StoreError};

const PASSWORD_MIN_CHARS: usize = 16;
/// Argon2id takes longer passwords, but mail clients and the old rule stop at 72 bytes.
const PASSWORD_MAX_BYTES: usize = 72;
const NAME_MAX_BYTES: usize = 256;
const NOTES_MAX_BYTES: usize = 2048;

/// Why mailbox work was refused. Each maps to one code the UI knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MailboxError {
    /// Not an address of one of our domains.
    #[error("invalid address")]
    InvalidAddress,
    /// A name reserved for the server (postmaster, abuse, ...).
    #[error("reserved address")]
    ReservedAddress,
    /// The password breaks the rule.
    #[error("invalid mailbox password")]
    InvalidPassword,
    /// Not a canonical UUID.
    #[error("invalid request id")]
    InvalidRequestId,
    /// Too long or holds control characters.
    #[error("invalid text")]
    InvalidText,
    /// The mailbox exists already.
    #[error("account conflict")]
    Exists,
    /// No such mailbox.
    #[error("account not found")]
    NotFound,
    /// The request id was used for another request.
    #[error("request id conflict")]
    RequestConflict,
    /// A failure the client cannot fix.
    #[error("internal error")]
    Internal,
}

impl From<StoreError> for MailboxError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::AccountExists => Self::Exists,
            StoreError::NotFound => Self::NotFound,
            StoreError::UnknownDomain | StoreError::InvalidDomain => Self::InvalidAddress,
            StoreError::RequestConflict => Self::RequestConflict,
            _ => Self::Internal,
        }
    }
}

/// An address of an existing or new mailbox, lower-cased.
pub fn mailbox_address(text: &str) -> Result<Address, MailboxError> {
    Address::parse(text).map_err(|_| MailboxError::InvalidAddress)
}

/// An address a new mailbox may take.
pub fn new_mailbox_address(text: &str) -> Result<Address, MailboxError> {
    let address = mailbox_address(text)?;
    if address.is_reserved() {
        Err(MailboxError::ReservedAddress)
    } else {
        Ok(address)
    }
}

/// The mailbox password rule: 16 characters or more, 72 bytes at most, no line breaks or NUL.
pub fn check_mailbox_password(password: &str) -> Result<(), MailboxError> {
    let acceptable = password.chars().count() >= PASSWORD_MIN_CHARS
        && password.len() <= PASSWORD_MAX_BYTES
        && !password.contains(['\r', '\n', '\0']);
    if acceptable {
        Ok(())
    } else {
        Err(MailboxError::InvalidPassword)
    }
}

/// A client request id: a UUID in its canonical lower-case form.
pub fn check_request_id(text: &str) -> Result<(), MailboxError> {
    let canonical = text.len() == 36
        && text.char_indices().all(|(index, character)| match index {
            8 | 13 | 18 | 23 => character == '-',
            _ => character.is_ascii_digit() || ('a'..='f').contains(&character),
        });
    if canonical {
        Ok(())
    } else {
        Err(MailboxError::InvalidRequestId)
    }
}

/// Free text of at most `limit` bytes without control characters.
pub fn check_text(text: &str, limit: usize) -> Result<(), MailboxError> {
    if text.len() > limit || text.chars().any(char::is_control) {
        Err(MailboxError::InvalidText)
    } else {
        Ok(())
    }
}

/// The name and notes of a mailbox, checked.
pub fn check_details(display_name: &str, notes: &str) -> Result<(), MailboxError> {
    check_text(display_name, NAME_MAX_BYTES)?;
    check_text(notes, NOTES_MAX_BYTES)
}

/// A mailbox to create.
#[derive(Debug, Clone)]
pub struct Creation {
    /// The client's request id.
    pub request_id: String,
    /// The new address.
    pub address: Address,
    /// The password the owner chose.
    pub password: Secret<String>,
    /// The owner's name for it.
    pub display_name: String,
    /// The owner's notes.
    pub notes: String,
}

/// The dashboard's mailbox work.
#[derive(Debug, Clone)]
pub struct Mailboxes {
    store: Arc<Mutex<Store>>,
    hasher: Arc<PasswordHasher>,
}

impl Mailboxes {
    /// Mailbox work over the shared store and password hasher.
    #[must_use]
    pub fn new(store: Arc<Mutex<Store>>, hasher: Arc<PasswordHasher>) -> Self {
        Self { store, hasher }
    }

    /// Every mailbox, newest first.
    pub fn list(&self) -> Result<Vec<Mailbox>, MailboxError> {
        Ok(self.lock()?.mailboxes()?)
    }

    /// One mailbox.
    pub fn get(&self, address: &Address) -> Result<Mailbox, MailboxError> {
        self.lock()?.mailbox(address)?.ok_or(MailboxError::NotFound)
    }

    /// Creates a mailbox; a repeated request returns as done without running again.
    pub fn create(&self, creation: &Creation, now: i64) -> Result<Outcome, MailboxError> {
        let hash = self.hash(&creation.password)?;
        let operation = Operation {
            request_id: &creation.request_id,
            address: &creation.address,
            now,
        };
        let mailbox = NewMailbox {
            password_hash: &hash,
            display_name: &creation.display_name,
            notes: &creation.notes,
        };
        Ok(self.lock()?.create_mailbox(&operation, &mailbox)?)
    }

    /// Sets a new password.
    pub fn reset_password(
        &self,
        (request_id, address): (&str, &Address),
        password: &Secret<String>,
        now: i64,
    ) -> Result<Outcome, MailboxError> {
        self.get(address)?;
        let hash = self.hash(password)?;
        let operation = Operation {
            request_id,
            address,
            now,
        };
        Ok(self.lock()?.reset_mailbox_password(&operation, &hash)?)
    }

    /// Replaces the name and notes.
    pub fn set_details(
        &self,
        address: &Address,
        details: (&str, &str),
        now: i64,
    ) -> Result<(), MailboxError> {
        Ok(self.lock()?.set_mailbox_details(address, details, now)?)
    }

    /// Whether the mailbox signs in with two steps (D-261).
    pub fn two_step(&self, address: &Address) -> Result<bool, MailboxError> {
        Ok(self.lock()?.two_step_enabled(address)?)
    }

    /// The owner's reset of a mailbox's two-step sign-in, for a user who lost the
    /// authenticator: TOTP and recovery codes go, the normal password works in mail apps
    /// again (app passwords stay until the user removes them). Returns whether it was on.
    pub fn reset_two_step(&self, address: &Address) -> Result<bool, MailboxError> {
        let mut store = self.lock()?;
        let account = store.find_account(address)?.ok_or(MailboxError::NotFound)?;
        Ok(store.disable_two_step(account)?)
    }

    /// Whether the owner requires two-step sign-in for the mailbox (D-264).
    pub fn two_step_required(&self, address: &Address) -> Result<bool, MailboxError> {
        let store = self.lock()?;
        let account = store.find_account(address)?.ok_or(MailboxError::NotFound)?;
        Ok(store.two_step_required(account)?)
    }

    /// The owner requires (or stops requiring) two-step sign-in for the mailbox.
    pub fn require_two_step(&self, address: &Address, required: bool) -> Result<(), MailboxError> {
        Ok(self.lock()?.set_two_step_required(address, required)?)
    }

    /// A mailbox user's own new password (the webmail's settings, R9 10.5): checked and hashed
    /// as the owner's reset is; the account's webmail sessions end.
    pub fn change_password(
        &self,
        address: &Address,
        password: &Secret<String>,
        now: i64,
    ) -> Result<(), MailboxError> {
        let hash = self.hash(password)?;
        Ok(self
            .lock()?
            .set_password_hash(address, hash.expose(), now)?)
    }

    fn hash(&self, password: &Secret<String>) -> Result<Secret<String>, MailboxError> {
        check_mailbox_password(password.expose())?;
        self.hasher
            .hash(password)
            .map(Secret::new)
            .map_err(|_| MailboxError::Internal)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Store>, MailboxError> {
        self.store.lock().map_err(|_| MailboxError::Internal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_follow_the_old_rules() {
        for bad in [
            "",
            "@rsalehin24.me",
            "two@@rsalehin24.me",
            "--help@rsalehin24.me",
            ".leading@rsalehin24.me",
            "trailing.@rsalehin24.me",
            "two..segments@rsalehin24.me",
            "space here@rsalehin24.me",
            "path/name@rsalehin24.me",
            "path\\name@rsalehin24.me",
            "line\nfeed@rsalehin24.me",
            "nul\0byte@rsalehin24.me",
            "非ASCII@rsalehin24.me",
        ] {
            assert_eq!(
                mailbox_address(bad).map(drop),
                Err(MailboxError::InvalidAddress),
                "{bad:?}"
            );
        }
        let long = format!("{}@rsalehin24.me", "x".repeat(65));
        assert_eq!(
            mailbox_address(&long).map(drop),
            Err(MailboxError::InvalidAddress)
        );
        assert_eq!(
            new_mailbox_address("Postmaster@rsalehin24.me").map(drop),
            Err(MailboxError::ReservedAddress)
        );
        let address = new_mailbox_address("New.Box@RSalehin24.me").expect("valid");
        assert_eq!(address.as_str(), "new.box@rsalehin24.me");
    }

    #[test]
    fn passwords_follow_the_old_rules() {
        for bad in [
            String::new(),
            "x".repeat(15),
            format!("{} ", "é".repeat(36)),
            "x".repeat(73),
            format!("{}\r", "x".repeat(16)),
            format!("{}\n", "x".repeat(16)),
            format!("{}\0", "x".repeat(16)),
        ] {
            assert_eq!(
                check_mailbox_password(&bad),
                Err(MailboxError::InvalidPassword)
            );
        }
        assert!(check_mailbox_password(&"x".repeat(16)).is_ok());
        assert!(check_mailbox_password(&"x".repeat(72)).is_ok());
    }

    #[test]
    fn request_ids_are_canonical_uuids() {
        assert!(check_request_id("0f8fad5b-d9cb-469f-a165-70867728950e").is_ok());
        for bad in [
            "0F8FAD5B-D9CB-469F-A165-70867728950E",
            "{0f8fad5b-d9cb-469f-a165-70867728950e}",
            "0f8fad5bd9cb469fa16570867728950e",
            "0f8fad5b-d9cb-469f-a165-70867728950",
            "0f8fad5b-d9cb-469f-a165-70867728950g",
            "",
        ] {
            assert_eq!(
                check_request_id(bad),
                Err(MailboxError::InvalidRequestId),
                "{bad}"
            );
        }
    }

    #[test]
    fn free_text_is_bounded_and_printable() {
        assert!(check_details("Operations", "Line one, then more").is_ok());
        assert_eq!(
            check_details("tab\there", ""),
            Err(MailboxError::InvalidText)
        );
        assert_eq!(
            check_details("", "new\nline"),
            Err(MailboxError::InvalidText)
        );
        assert_eq!(
            check_details(&"x".repeat(257), ""),
            Err(MailboxError::InvalidText)
        );
        assert!(check_details(&"x".repeat(256), &"y".repeat(2048)).is_ok());
        assert_eq!(
            check_details("", &"é".repeat(1025)),
            Err(MailboxError::InvalidText)
        );
    }
}
