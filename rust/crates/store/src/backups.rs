//! The backup catalog (7.8): runs and the snapshots in the bucket, as `GET /api/backups`
//! lists them; and what a restored store needs before it starts.

use rusqlite::params;

use crate::{Store, StoreError};

/// One backup run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupRun {
    /// Its number.
    pub id: i64,
    /// `backup`.
    pub kind: String,
    /// The snapshot it wrote, if any.
    pub snapshot: String,
    /// `complete` or `failed`.
    pub state: String,
    /// Unix time it started.
    pub created: i64,
    /// Unix time it ended.
    pub updated: i64,
    /// Why it failed.
    pub error: String,
}

/// One snapshot in the bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRow {
    /// Its id.
    pub id: String,
    /// Unix time of the database copy.
    pub cutoff: i64,
    /// Unix time the run checked it.
    pub observed: i64,
    /// The manifest and a sample of objects read back correctly.
    pub verified: bool,
    /// Files in it.
    pub files: i64,
    /// Files the database referred to that were gone.
    pub missing: i64,
}

/// Runs kept in the log: a month and more of daily runs with hourly retries between.
pub(crate) const KEPT_RUNS: i64 = 500;

impl Store {
    /// Records a finished run, with its snapshot when it wrote one.
    pub fn record_backup(
        &mut self,
        run: &BackupRun,
        snapshot: Option<&SnapshotRow>,
    ) -> Result<(), StoreError> {
        let transaction = self.immediate()?;
        transaction.execute(
            "INSERT INTO backup_runs (kind, snapshot, state, created, updated, error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                run.kind,
                run.snapshot,
                run.state,
                run.created,
                run.updated,
                run.error
            ],
        )?;
        if let Some(row) = snapshot {
            transaction.execute(
                "INSERT INTO backup_snapshots (id, cutoff, observed, verified, files, missing)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (id) DO UPDATE SET observed = ?3, verified = ?4",
                params![
                    row.id,
                    row.cutoff,
                    row.observed,
                    row.verified,
                    row.files,
                    row.missing
                ],
            )?;
        }
        // A bucket failing for weeks must not grow the log for ever.
        transaction.execute(
            "DELETE FROM backup_runs WHERE id <= (SELECT max(id) FROM backup_runs) - ?1",
            [KEPT_RUNS],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Forgets the snapshots the bucket no longer has.
    pub fn keep_snapshots(&mut self, kept: &[String]) -> Result<(), StoreError> {
        let transaction = self.immediate()?;
        let known: Vec<String> = transaction
            .prepare("SELECT id FROM backup_snapshots")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for id in known.iter().filter(|id| !kept.contains(id)) {
            transaction.execute("DELETE FROM backup_snapshots WHERE id = ?1", [id])?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// A page of snapshots, newest first, and how many there are.
    pub fn snapshot_page(
        &self,
        (offset, limit): (i64, i64),
    ) -> Result<(Vec<SnapshotRow>, i64), StoreError> {
        let total =
            self.connection
                .query_row("SELECT count(*) FROM backup_snapshots", [], |row| {
                    row.get(0)
                })?;
        let rows = self
            .connection
            .prepare(
                "SELECT id, cutoff, observed, verified, files, missing FROM backup_snapshots
                 ORDER BY cutoff DESC, id DESC LIMIT ?1 OFFSET ?2",
            )?
            .query_map(params![limit, offset], snapshot_from)?
            .collect::<Result<_, _>>()?;
        Ok((rows, total))
    }

    /// A page of runs, newest first, and how many there are.
    pub fn backup_run_page(
        &self,
        (offset, limit): (i64, i64),
    ) -> Result<(Vec<BackupRun>, i64), StoreError> {
        let total = self
            .connection
            .query_row("SELECT count(*) FROM backup_runs", [], |row| row.get(0))?;
        let rows = self
            .connection
            .prepare(
                "SELECT id, kind, snapshot, state, created, updated, error FROM backup_runs
                 ORDER BY id DESC LIMIT ?1 OFFSET ?2",
            )?
            .query_map(params![limit, offset], |row| {
                Ok(BackupRun {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    snapshot: row.get(2)?,
                    state: row.get(3)?,
                    created: row.get(4)?,
                    updated: row.get(5)?,
                    error: row.get(6)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok((rows, total))
    }

    /// The newest snapshot and the newest run, for the Server page and the backup alert.
    pub fn backup_status(&self) -> Result<(Option<SnapshotRow>, Option<BackupRun>), StoreError> {
        let (snapshots, _) = self.snapshot_page((0, 1))?;
        let (runs, _) = self.backup_run_page((0, 1))?;
        Ok((snapshots.into_iter().next(), runs.into_iter().next()))
    }

    /// After a restore, before the first start: sign-in is closed until the owner re-enrols
    /// with `mailadmin bootstrap` (old 9.3 rule; sessions and codes go), and every folder gets
    /// a new UIDVALIDITY, because UIDs given out after the snapshot will be given out again.
    pub fn prepare_restored(&mut self, now: i64) -> Result<(), StoreError> {
        let transaction = self.immediate()?;
        transaction.execute(
            "UPDATE admin_auth SET initialized = 0, revision = revision + 1,
             bootstrap_hash = NULL, bootstrap_expiry = 0, enrollment_secret = NULL,
             enrollment_expiry = 0, pending_secret = NULL, pending_expiry = 0,
             pending_session = NULL WHERE id = 1",
            [],
        )?;
        for table in ["sessions", "auth_challenges", "otp_codes"] {
            transaction.execute(&format!("DELETE FROM {table}"), [])?;
        }
        let folders: Vec<i64> = transaction
            .prepare("SELECT id FROM folders ORDER BY id")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for folder in folders {
            let uidvalidity = crate::folders::next_uidvalidity(&transaction, now)?;
            transaction.execute(
                "UPDATE folders SET uidvalidity = ?2 WHERE id = ?1",
                params![folder, uidvalidity],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }
}

fn snapshot_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<SnapshotRow> {
    Ok(SnapshotRow {
        id: row.get(0)?,
        cutoff: row.get(1)?,
        observed: row.get(2)?,
        verified: row.get(3)?,
        files: row.get(4)?,
        missing: row.get(5)?,
    })
}
