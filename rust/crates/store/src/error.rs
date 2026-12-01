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
    /// The domain is not in the domain table.
    #[error("unknown domain")]
    UnknownDomain,
    /// An account with this address exists.
    #[error("account already exists")]
    AccountExists,
    /// No such account, folder or message.
    #[error("not found")]
    NotFound,
    /// No more UIDs can be assigned in this folder.
    #[error("folder has no free UID")]
    UidExhausted,
}
