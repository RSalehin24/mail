//! A consistent copy of the store for backups (7.8, 02 section 11 step 1): the database copied
//! with SQLite's online backup through a connection of its own, inside one read transaction, so
//! the copy is consistent and the server's connection (and the lock around it) is never held:
//! mail keeps flowing during the copy (WAL readers do not block writers). The files that copy
//! refers to are
//! read from the copy itself, so the list matches the database exactly. Message, queue and
//! archive files never change once written, so reading them afterwards is safe; one deleted
//! in between is simply missing and is reported.

use std::path::Path;

use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};

use crate::StoreError;

/// The database's file name in the data directory.
pub const DATABASE_FILE: &str = "mailadmin.db";

/// Copies the database in `data_directory` to `destination` (a new file) and returns the data
/// files the copy refers to, relative to the data directory.
pub fn snapshot_database(
    data_directory: &Path,
    destination: &Path,
) -> Result<Vec<String>, StoreError> {
    let source = Connection::open_with_flags(
        data_directory.join(DATABASE_FILE),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    source.execute_batch("BEGIN")?;
    // The first read fixes the transaction's view; the whole copy reads that one view, so
    // writes by the server neither restart the copy nor show up half-way in it.
    source.query_row("SELECT count(*) FROM sqlite_schema", [], |row| {
        row.get::<_, i64>(0)
    })?;
    let mut target = Connection::open(destination)?;
    // -1: every page in one step, all inside the read transaction.
    let finished = Backup::new(&source, &mut target)?.step(-1)?;
    if finished != StepResult::Done {
        // Busy or locked: a writer holds an exclusive lock, which WAL mode never takes.
        return Err(StoreError::InUse);
    }
    drop(target);
    source.execute_batch("COMMIT")?;
    referenced_files(destination)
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
