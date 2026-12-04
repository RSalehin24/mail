//! Errors of the storage layer.

/// What can go wrong while reading or changing stored mail.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The database failed.
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    /// A file operation failed.
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
    /// The system random source failed.
    #[error("random source unavailable")]
    Random,
    /// The database was written by a newer version; downgrading is a restore, not a migration.
    #[error("database schema {found} is newer than this program supports ({supported})")]
    NewerSchema {
        /// Version found in the database.
        found: i64,
        /// Newest version this build knows.
        supported: i64,
    },
    /// Another process or `Store` has this data directory open.
    #[error("the mail store is already in use")]
    InUse,
    /// Message files exist but the database is missing or empty; starting would orphan them.
    #[error("the database is missing or empty but mail files exist; restore the database")]
    DatabaseMissing,
    /// A stored message no longer matches its recorded checksum.
    #[error("stored message is corrupt")]
    Corrupt,
    /// The text is not a domain name.
    #[error("invalid domain name")]
    InvalidDomain,
    /// A quarantined file that was never moved to a mailbox needs a target address.
    #[error("the file has no owner; name the mailbox to restore it to")]
    NoOwner,
    /// The domain is not in the domain table.
    #[error("unknown domain")]
    UnknownDomain,
    /// An account with this address exists.
    #[error("account already exists")]
    AccountExists,
    /// The folder name is empty, too long, has empty levels or forbidden characters, or the
    /// new place is inside the folder being renamed.
    #[error("invalid folder name")]
    InvalidFolderName,
    /// A folder with this name exists.
    #[error("folder already exists")]
    FolderExists,
    /// The folder is one of those every account must have.
    #[error("this folder cannot be renamed or deleted")]
    ProtectedFolder,
    /// The dashboard is already set up, or the setup token is no longer current.
    #[error("setup is closed")]
    SetupClosed,
    /// No such account, folder or message.
    #[error("not found")]
    NotFound,
    /// A forwarding rule would send mail to one of our own domains.
    #[error("forwarding must lead to an outside address")]
    InvalidForwarding,
    /// A message was queued with no one to send it to.
    #[error("a queued message needs at least one recipient")]
    NoRecipients,
    /// No more UIDs can be assigned in this folder.
    #[error("folder has no free UID")]
    UidExhausted,
    /// A domain of that name exists already.
    #[error("domain already exists")]
    DomainExists,
    /// The primary domain cannot be removed.
    #[error("primary domain")]
    DomainPrimary,
    /// A mailbox or rule still uses the domain.
    #[error("domain in use")]
    DomainInUse,
    /// The mailbox is larger than an archive may be (32 MiB, 2,000 messages).
    #[error("mailbox too large to archive")]
    ArchiveTooLarge,
    /// The deleted mailbox was restored or its archive expired.
    #[error("deleted mailbox no longer recoverable")]
    RecoveryUnavailable,
    /// The policy breaks its limits.
    #[error("invalid recovery policy")]
    InvalidPolicy,
    /// Too many alert mails wait already (256); the condition is looked at again next round.
    #[error("notification outbox full")]
    AlertOutboxFull,
    /// The rules changed since the client read them.
    #[error("settings changed")]
    RevisionChanged,
    /// A request id already used for another action or mailbox.
    #[error("request id already used for another request")]
    RequestConflict,
    /// The account already has a label by that name.
    #[error("label exists")]
    LabelExists,
}

impl StoreError {
    /// Whether the failure is a full disk or quota, which a sender should simply retry later.
    #[must_use]
    pub fn is_out_of_space(&self) -> bool {
        use std::io::ErrorKind::{QuotaExceeded, StorageFull};
        match self {
            Self::Io(error) => matches!(error.kind(), StorageFull | QuotaExceeded),
            Self::Database(error) => {
                error.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull)
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_disk_is_told_apart_from_other_failures() {
        let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
        assert!(StoreError::from(full).is_out_of_space());
        let code = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL);
        let database = rusqlite::Error::SqliteFailure(code, None);
        assert!(StoreError::from(database).is_out_of_space());
        assert!(!StoreError::NotFound.is_out_of_space());
    }
}
