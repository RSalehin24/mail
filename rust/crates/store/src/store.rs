//! Opening the store and setting aside what an interrupted run left behind.

use std::collections::HashSet;
use std::fs::{File, OpenOptions, Permissions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::Connection;

use crate::files::{Files, create_private_directory, sync_directory};
use crate::{StoreError, reserve, schema};

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const PRIVATE_FILE: u32 = 0o600;
use crate::snapshot::DATABASE_FILE as DATABASE;

/// The mail store of one data directory. Holds an exclusive lock for as long as it lives, so
/// repair can never run beside another process's delivery.
#[derive(Debug)]
pub struct Store {
    pub(crate) connection: Connection,
    pub(crate) files: Files,
    pub(crate) directory: PathBuf,
    _lock: File,
}

/// What startup repair found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RepairReport {
    /// Unrecorded files that were moved to `quarantine/`.
    pub quarantined_files: usize,
    /// Recorded files that are missing on disk (queued ones as `queue/<name>`). Rows are kept
    /// for the operator to restore.
    pub missing_files: Vec<String>,
    /// Entries below `mail/` and `queue/` the store did not create; left untouched.
    pub unexpected_entries: Vec<String>,
    /// Leftovers removed from `archive/` (plain temporary copies, unfinished writes,
    /// archives without a record).
    pub archive_leftovers: usize,
}

impl Store {
    /// Opens (creating if needed) the store below `data_directory` and migrates its schema.
    /// On a full disk the reserve set aside by `keep_reserve` is given up to get started.
    pub fn open(data_directory: &Path) -> Result<Self, StoreError> {
        reserve::retrying(data_directory, || Self::open_once(data_directory))
    }

    /// Sets a block of disk aside (if there is room), so that a later full disk cannot stop
    /// the server from starting or deleting mail.
    pub fn keep_reserve(&self) -> Result<(), StoreError> {
        reserve::ensure(&self.directory)
    }

    fn open_once(data_directory: &Path) -> Result<Self, StoreError> {
        create_data_directory(data_directory)?;
        let lock = lock_directory(data_directory)?;
        let files = Files::open(data_directory)?;
        let database = data_directory.join(DATABASE);
        refuse_lost_database(&database, &files)?;
        ensure_private_file(&database)?;
        let mut connection = Connection::open(&database)?;
        connection.busy_timeout(BUSY_TIMEOUT)?;
        // Durability over speed: an acknowledged message must survive power loss.
        connection.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;
             PRAGMA journal_size_limit=16777216;",
        )?;
        schema::migrate(&mut connection)?;
        Ok(Self {
            connection,
            files,
            directory: data_directory.to_path_buf(),
            _lock: lock,
        })
    }

    /// Quarantines unrecorded files and reports recorded files that are gone.
    ///
    /// Call once at startup, before any delivery runs.
    pub fn repair(&mut self) -> Result<RepairReport, StoreError> {
        let mut recorded = self.recorded_files()?;
        let listing = self.files.list()?;
        let mut report = RepairReport {
            unexpected_entries: listing.unexpected,
            ..RepairReport::default()
        };
        for file in listing.files {
            if !recorded.remove(&file) {
                self.files.quarantine(&file)?;
                report.quarantined_files += 1;
            }
        }
        report.missing_files = recorded.into_iter().collect();
        self.repair_queue(&mut report)?;
        report.archive_leftovers = self.repair_archives()?;
        report.missing_files.sort();
        report.unexpected_entries.sort();
        Ok(report)
    }

    /// The same for `queue/`; its names are reported as `queue/<name>`.
    fn repair_queue(&self, report: &mut RepairReport) -> Result<(), StoreError> {
        let mut recorded: HashSet<String> = self.recorded_outbound()?.into_iter().collect();
        let listing = self.files.list_outbound()?;
        for name in listing.files {
            if !recorded.remove(&name) {
                self.files.quarantine_outbound(&name)?;
                report.quarantined_files += 1;
            }
        }
        let in_queue = |name: String| format!("queue/{name}");
        report
            .missing_files
            .extend(recorded.into_iter().map(in_queue));
        report
            .unexpected_entries
            .extend(listing.unexpected.into_iter().map(in_queue));
        Ok(())
    }

    fn recorded_files(&self) -> Result<HashSet<String>, StoreError> {
        let mut statement = self.connection.prepare("SELECT file FROM messages")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

fn create_data_directory(path: &Path) -> Result<(), StoreError> {
    create_private_directory(path)?;
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => sync_directory(parent),
        _ => Ok(()),
    }
}

fn lock_directory(data_directory: &Path) -> Result<File, StoreError> {
    let path = data_directory.join("lock");
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(PRIVATE_FILE)
        .open(path)?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(std::fs::TryLockError::WouldBlock) => Err(StoreError::InUse),
        Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

/// A new database beside existing mail means the old one was lost: stop, do not start over.
fn refuse_lost_database(database: &Path, files: &Files) -> Result<(), StoreError> {
    let has_mail = files
        .list()?
        .files
        .iter()
        .any(|file| !file.starts_with("tmp/"));
    if has_mail && !has_schema(database)? {
        Err(StoreError::DatabaseMissing)
    } else {
        Ok(())
    }
}

/// Whether the file is a database this program has set up. A copy taken without its log can be
/// a bare header with no tables, which is as lost as a missing file.
fn has_schema(database: &Path) -> Result<bool, StoreError> {
    if !std::fs::metadata(database).is_ok_and(|metadata| metadata.len() > 0) {
        return Ok(false);
    }
    let version: i64 =
        Connection::open(database)?.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    Ok(version > 0)
}

/// Creates the database owner-only before SQLite opens it; its WAL files inherit the mode.
fn ensure_private_file(path: &Path) -> Result<(), StoreError> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(PRIVATE_FILE)
        .open(path)?;
    std::fs::set_permissions(path, Permissions::from_mode(PRIVATE_FILE))?;
    Ok(())
}
