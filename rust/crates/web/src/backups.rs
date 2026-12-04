//! The backup catalog for the dashboard (7.8, 00-INVENTORY 1.7.6): snapshots and runs, read
//! from the store. Backups run on their own schedule; the API only lists them.

use std::sync::{Arc, Mutex, PoisonError};

use mailadmin_store::{BackupRun, SnapshotRow, Store, StoreError};

/// One page of a listing, with the page shown (clamped to the last) and the total.
#[derive(Debug, Clone)]
pub struct Page<T> {
    /// The items, newest first.
    pub items: Vec<T>,
    /// How many there are.
    pub total: i64,
    /// The page shown.
    pub page: i64,
}

/// The catalog.
#[derive(Debug, Clone)]
pub struct BackupsDesk {
    store: Arc<Mutex<Store>>,
}

impl BackupsDesk {
    /// The catalog of `store`.
    #[must_use]
    pub fn new(store: Arc<Mutex<Store>>) -> Self {
        Self { store }
    }

    /// Page `page` (from 1) of `size` snapshots.
    pub fn snapshots(&self, (page, size): (i64, i64)) -> Result<Page<SnapshotRow>, StoreError> {
        let store = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        let (_, total) = store.snapshot_page((0, 0))?;
        let page = clamp(page, size, total);
        let (items, total) = store.snapshot_page(((page - 1) * size, size))?;
        Ok(Page { items, total, page })
    }

    /// Page `page` (from 1) of `size` runs.
    pub fn runs(&self, (page, size): (i64, i64)) -> Result<Page<BackupRun>, StoreError> {
        let store = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        let (_, total) = store.backup_run_page((0, 0))?;
        let page = clamp(page, size, total);
        let (items, total) = store.backup_run_page(((page - 1) * size, size))?;
        Ok(Page { items, total, page })
    }

    /// The newest run, for the listing's `observation`.
    pub fn last_run(&self) -> Result<Option<BackupRun>, StoreError> {
        let store = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(store.backup_status()?.1)
    }
}

/// A page past the end shows the last.
fn clamp(page: i64, size: i64, total: i64) -> i64 {
    page.min(((total + size - 1) / size).max(1))
}
