//! Opening the store and repairing what an interrupted run left behind.

use std::collections::HashSet;
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;

use crate::files::Files;
use crate::{StoreError, schema};

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The mail store of one data directory. One writer at a time.
#[derive(Debug)]
pub struct Store {
    pub(crate) connection: Connection,
    pub(crate) files: Files,
}

/// What startup repair found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RepairReport {
    /// Files that were never recorded (an interrupted delivery) and were deleted.
    pub removed_files: usize,
    /// Recorded files that are missing on disk. Rows are kept for the operator to restore.
    pub missing_files: Vec<String>,
}

impl Store {
    /// Opens (creating if needed) the store below `data_directory` and migrates its schema.
    pub fn open(data_directory: &Path) -> Result<Self, StoreError> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(data_directory)?;
        let files = Files::open(data_directory)?;
        let mut connection = Connection::open(data_directory.join("mailadmin.db"))?;
        connection.busy_timeout(BUSY_TIMEOUT)?;
        // Durability over speed: an acknowledged message must survive power loss.
        connection.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;",
        )?;
        schema::migrate(&mut connection)?;
        Ok(Self { connection, files })
    }

    /// Removes unrecorded files and reports recorded files that are gone.
    ///
    /// Call once at startup, before any delivery runs.
    pub fn repair(&mut self) -> Result<RepairReport, StoreError> {
        let mut recorded = self.recorded_files()?;
        let mut report = RepairReport::default();
        for file in self.files.list()? {
            if !recorded.remove(&file) {
                self.files.remove(&file)?;
                report.removed_files += 1;
            }
        }
        report.missing_files = recorded.into_iter().collect();
        report.missing_files.sort();
        Ok(report)
    }

    fn recorded_files(&self) -> Result<HashSet<String>, StoreError> {
        let mut statement = self.connection.prepare("SELECT file FROM messages")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
