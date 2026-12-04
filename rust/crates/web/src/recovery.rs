//! Deleting mailboxes for the dashboard (7.10, 00-INVENTORY 1.7 and 4.5): the deletion policy,
//! the deleted list, and deletion into an archive sealed with the key file (D-191). Restore is
//! the `mailadmin restore-mailbox` command (D-210). Permanent deletion stays off, as it was in
//! production (`capabilities.permanent_deletion` is false).

use std::sync::{Arc, Mutex, MutexGuard};

use mailadmin_core::Address;
use mailadmin_store::{
    Deletion, Operation, Outcome, RecoveryPolicy, RecoveryRecord, Store, StoreError,
};

use crate::SecretKeys;
use crate::mailboxes::{check_request_id, check_text, mailbox_address};

/// Retention choices with their days; `none` is permanent deletion.
const RETENTIONS: [(&str, Option<i64>); 3] = [
    ("7_days", Some(7)),
    ("30_days", Some(30)),
    ("forever", None),
];
const PERMANENT: &str = "none";
const DAY: i64 = 86_400;
/// A protection reason's longest length, in UTF-8 bytes.
const REASON_MAX_BYTES: usize = 128;
/// The page sizes the list offers.
pub const PAGE_SIZES: [i64; 4] = [5, 10, 20, 50];

/// Why recovery work was refused. Each maps to one code the UI knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RecoveryError {
    /// The confirmation does not repeat the address, or was not acknowledged.
    #[error("deletion confirmation required")]
    ConfirmationRequired,
    /// Not one of the retention choices.
    #[error("invalid retention")]
    InvalidRetention,
    /// The policy turns deletion off.
    #[error("deletion disabled")]
    Disabled,
    /// The mailbox is protected by the policy.
    #[error("protected recipient")]
    Protected,
    /// Deletion without an archive is not offered.
    #[error("permanent deletion disabled")]
    PermanentDisabled,
    /// The policy changed since the client read it.
    #[error("recovery policy changed")]
    PolicyChanged,
    /// The policy breaks its rules.
    #[error("recovery policy invalid")]
    InvalidPolicy,
    /// No such mailbox.
    #[error("account not found")]
    NotFound,
    /// The address is not a mailbox address.
    #[error("invalid address")]
    InvalidAddress,
    /// The request id is not a canonical UUID.
    #[error("invalid request id")]
    InvalidRequestId,
    /// The request id was used for something else.
    #[error("request id conflict")]
    RequestConflict,
    /// The mailbox is too large to archive.
    #[error("mailbox too large to archive")]
    TooLarge,
    /// A failure the client cannot fix.
    #[error("internal error")]
    Internal,
}

impl From<StoreError> for RecoveryError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::NotFound => Self::NotFound,
            StoreError::RequestConflict => Self::RequestConflict,
            StoreError::RevisionChanged => Self::PolicyChanged,
            StoreError::InvalidPolicy => Self::InvalidPolicy,
            StoreError::ArchiveTooLarge => Self::TooLarge,
            _ => Self::Internal,
        }
    }
}

/// A deletion as the client asks for it.
#[derive(Debug, Clone)]
pub struct DeleteRequest {
    /// The client's UUID.
    pub request_id: String,
    /// The mailbox.
    pub email: String,
    /// The address typed again.
    pub confirmation: String,
    /// The owner ticked the acknowledgement.
    pub acknowledged: bool,
    /// The retention chosen.
    pub retention: String,
    /// The policy revision the client saw.
    pub policy_revision: i64,
    /// Delete without an archive.
    pub permanent: bool,
}

/// One page of deleted mailboxes.
#[derive(Debug, Clone)]
pub struct RecoveryPage {
    /// The records, newest first.
    pub records: Vec<RecoveryRecord>,
    /// How many there are.
    pub total: i64,
    /// The page shown (clamped to the last).
    pub page: i64,
}

/// The dashboard's recovery work.
#[derive(Debug, Clone)]
pub struct RecoveryDesk {
    store: Arc<Mutex<Store>>,
    keys: Arc<SecretKeys>,
}

/// The purpose an archive is sealed for: one record's, so archives cannot be swapped.
#[must_use]
pub fn archive_purpose(id: &str) -> String {
    format!("deleted-mailbox:{id}")
}

impl RecoveryDesk {
    /// Recovery over `store`, sealing with `keys`.
    #[must_use]
    pub fn new(store: Arc<Mutex<Store>>, keys: Arc<SecretKeys>) -> Self {
        Self { store, keys }
    }

    /// The policy.
    pub fn policy(&self) -> Result<RecoveryPolicy, RecoveryError> {
        Ok(self.lock()?.recovery_policy()?)
    }

    /// Saves `policy` if its revision is current and it keeps the rules.
    pub fn set_policy(&self, policy: &RecoveryPolicy) -> Result<RecoveryPolicy, RecoveryError> {
        let mut store = self.lock()?;
        // A stale revision is reported before what is wrong with the policy, as before.
        if store.recovery_policy()?.revision != policy.revision {
            return Err(RecoveryError::PolicyChanged);
        }
        check_policy(policy)?;
        Ok(store.set_recovery_policy(policy)?)
    }

    /// Page `page` (from 1) of `size` records; a page past the end shows the last.
    pub fn page(&self, (page, size): (i64, i64)) -> Result<RecoveryPage, RecoveryError> {
        let store = self.lock()?;
        let (_, total) = store.recovery_page((0, 0))?;
        let last = ((total + size - 1) / size).max(1);
        let page = page.min(last);
        let (records, total) = store.recovery_page(((page - 1) * size, size))?;
        Ok(RecoveryPage {
            records,
            total,
            page,
        })
    }

    /// Archives and deletes a mailbox while the store is held, so no mail arrives in
    /// between. A repeated request returns without doing it again.
    pub fn delete(&self, request: &DeleteRequest, now: i64) -> Result<(), RecoveryError> {
        check_request_id(&request.request_id).map_err(|_| RecoveryError::InvalidRequestId)?;
        let address = mailbox_address(&request.email).map_err(|_| RecoveryError::InvalidAddress)?;
        if !request.acknowledged || request.confirmation != request.email {
            return Err(RecoveryError::ConfirmationRequired);
        }
        let mut store = self.lock()?;
        let operation = Operation {
            request_id: &request.request_id,
            address: &address,
            now,
        };
        if store.deletion_repeated(&operation)? {
            return repeat_matches(&store, request);
        }
        allowed(&store.recovery_policy()?, request, &address)?;
        let days = retention_days(&request.retention)?;
        // The request id names the record and the archive.
        let id = request.request_id.as_str();
        let plain = store.export_mailbox(&address, id)?;
        let sealed = self
            .keys
            .seal_bytes(&plain, &archive_purpose(id))
            .map_err(|_| RecoveryError::Internal)?;
        let deletion = Deletion {
            operation,
            id,
            retention: &request.retention,
            deadline: days.map(|days| now + days * DAY),
            policy_revision: request.policy_revision,
        };
        match store.delete_to_archive(&deletion, &sealed)? {
            Outcome::Done | Outcome::Repeated => Ok(()),
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, Store>, RecoveryError> {
        self.store.lock().map_err(|_| RecoveryError::Internal)
    }
}

/// A repeat must ask for what was done: another retention is a conflict (the old rule), not
/// a success for a deletion that kept the archive differently.
fn repeat_matches(store: &Store, request: &DeleteRequest) -> Result<(), RecoveryError> {
    match store.recovery_record(&request.request_id)? {
        Some(record) if record.retention != request.retention => {
            Err(RecoveryError::RequestConflict)
        }
        _ => Ok(()),
    }
}

/// Days a retention keeps the archive; `None` keeps it. Permanent deletion is refused.
fn retention_days(retention: &str) -> Result<Option<i64>, RecoveryError> {
    if retention == PERMANENT {
        return Err(RecoveryError::PermanentDisabled);
    }
    RETENTIONS
        .iter()
        .find(|(name, _)| *name == retention)
        .map(|(_, days)| *days)
        .ok_or(RecoveryError::InvalidRetention)
}

/// The policy's own checks, in the old order: revision, enabled, protected, permanent.
fn allowed(
    policy: &RecoveryPolicy,
    request: &DeleteRequest,
    address: &Address,
) -> Result<(), RecoveryError> {
    if request.policy_revision != policy.revision {
        return Err(RecoveryError::PolicyChanged);
    }
    if !policy.enabled {
        return Err(RecoveryError::Disabled);
    }
    if policy
        .protected
        .iter()
        .any(|(email, _)| email == address.as_str())
    {
        return Err(RecoveryError::Protected);
    }
    if request.permanent || request.retention == PERMANENT {
        return Err(RecoveryError::PermanentDisabled);
    }
    Ok(())
}

/// Protected addresses in normal form, reasons of 1 to 128 bytes without control
/// characters, a known default retention; `none` only with permanent deletion allowed.
fn check_policy(policy: &RecoveryPolicy) -> Result<(), RecoveryError> {
    let known = policy.default_retention == PERMANENT
        || RETENTIONS
            .iter()
            .any(|(name, _)| *name == policy.default_retention);
    let permanent_ok = policy.default_retention != PERMANENT || policy.permanent_deletion_enabled;
    let protected_ok = policy.protected.iter().all(|(email, reason)| {
        let normal = mailbox_address(email).is_ok_and(|address| address.as_str() == email);
        // The old `bounded_text(reason, 128)` counted UTF-8 bytes.
        normal && !reason.is_empty() && check_text(reason, REASON_MAX_BYTES).is_ok()
    });
    if known && permanent_ok && protected_ok {
        Ok(())
    } else {
        Err(RecoveryError::InvalidPolicy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> RecoveryPolicy {
        RecoveryPolicy {
            revision: 1,
            enabled: true,
            permanent_deletion_enabled: false,
            default_retention: "7_days".to_owned(),
            protected: vec![("mail@rsalehin24.me".to_owned(), "notices".to_owned())],
        }
    }

    #[test]
    fn retentions_keep_their_days_and_none_is_refused() {
        assert_eq!(retention_days("7_days"), Ok(Some(7)));
        assert_eq!(retention_days("forever"), Ok(None));
        assert_eq!(
            retention_days("none"),
            Err(RecoveryError::PermanentDisabled)
        );
        assert_eq!(
            retention_days("1_day"),
            Err(RecoveryError::InvalidRetention)
        );
    }

    #[test]
    fn the_policy_keeps_its_rules() {
        assert_eq!(check_policy(&policy()), Ok(()));
        let mut upper = policy();
        upper.protected = vec![("Mail@rsalehin24.me".to_owned(), "x".to_owned())];
        let mut empty_reason = policy();
        empty_reason.protected = vec![("mail@rsalehin24.me".to_owned(), String::new())];
        let mut long_reason = policy();
        long_reason.protected = vec![("mail@rsalehin24.me".to_owned(), "é".repeat(65))];
        let mut none = policy();
        none.default_retention = "none".to_owned();
        let mut unknown = policy();
        unknown.default_retention = "1_day".to_owned();
        for bad in [upper, empty_reason, long_reason, none.clone(), unknown] {
            assert_eq!(check_policy(&bad), Err(RecoveryError::InvalidPolicy));
        }
        none.permanent_deletion_enabled = true;
        assert_eq!(check_policy(&none), Ok(()));
    }
}
