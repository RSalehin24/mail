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
    /// No more UIDs can be assigned in this folder.
    #[error("folder has no free UID")]
    UidExhausted,
}
