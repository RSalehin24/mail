//! A consistent copy of the store for backups (7.8, 02 section 11 step 1): the database copied
//! with SQLite's online backup while mail keeps flowing, and the files that copy refers to,
//! read from the copy itself, so the list matches the database exactly. Message, queue and
//! archive files never change once written, so reading them afterwards is safe; one deleted
//! in between is simply missing and is reported.

use std::path::Path;

use rusqlite::{Connection, MAIN_DB, OpenFlags};

use crate::{Store, StoreError};

/// The database's file name in the data directory.
pub const DATABASE_FILE: &str = "mailadmin.db";

impl Store {
    /// Copies the database to `destination` (a new file) and returns the data files the copy
    /// refers to, relative to the data directory.
    pub fn snapshot_to(&self, destination: &Path) -> Result<Vec<String>, StoreError> {
        self.connection
            .backup(MAIN_DB, destination, None::<fn(rusqlite::backup::Progress)>)?;
        referenced_files(destination)
    }
}

/// Message files under `mail/`, queued messages under `queue/` and deleted-mailbox archives
/// under `archive/`, as the database at `path` records them.
pub fn referenced_files(path: &Path) -> Result<Vec<String>, StoreError> {
    let copy = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut files: Vec<String> = Vec::new();
    for (query, prefix, suffix) in [
        ("SELECT file FROM messages ORDER BY file", "mail/", ""),
        (
            "SELECT DISTINCT file FROM outbound ORDER BY file",
            "queue/",
            "",
        ),
        (
            "SELECT id FROM recovery_records WHERE state = 'deleted' ORDER BY id",
            "archive/",
            ".enc",
        ),
    ] {
        let mut statement = copy.prepare(query)?;
        let names = statement.query_map([], |row| row.get::<_, String>(0))?;
        for name in names {
            files.push(format!("{prefix}{}{suffix}", name?));
        }
    }
    Ok(files)
}
