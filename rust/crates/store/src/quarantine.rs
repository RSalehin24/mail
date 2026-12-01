//! Looking at quarantined files and putting them back.
//!
//! A quarantined file keeps the directory it came from, which is the mailbox address, so its
//! owner is known even when the database that recorded it is gone.

use std::time::UNIX_EPOCH;

use mailadmin_core::Address;
use rusqlite::{OptionalExtension, params};

use crate::messages::sha256_hex;
use crate::{AccountId, Flags, FolderId, NewMessage, Store, StoreError, Uid};

/// One file waiting in quarantine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quarantined {
    /// `<mailbox address or tmp>/<file name>`; what `restore_quarantined` takes.
    pub id: String,
    /// The mailbox it belonged to. `None` for a file that was still being written, which may
    /// be incomplete.
    pub owner: Option<Address>,
    /// Length in bytes.
    pub size: u64,
}

/// What restoring a quarantined file did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restored {
    /// Delivered into the mailbox's INBOX under a new UID.
    Delivered(Uid),
    /// The mailbox already holds the same bytes; only the quarantine copy was removed.
    AlreadyPresent,
}

impl Store {
    /// Every file in quarantine, sorted by id.
    pub fn quarantined(&self) -> Result<Vec<Quarantined>, StoreError> {
        let mut found = Vec::new();
        for id in self.files.list_quarantine()? {
            let size = std::fs::metadata(self.files.quarantined_path(&id))?.len();
            let owner = id
                .split_once('/')
                .and_then(|(owner, _)| Address::parse(owner).ok());
            found.push(Quarantined { id, owner, size });
        }
        found.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(found)
    }

    /// Delivers a quarantined file into the INBOX of its owner, or of `to` when given (needed
    /// for a file without an owner). The quarantine copy goes only after the mail is stored.
    pub fn restore_quarantined(
        &mut self,
        id: &str,
        to: Option<&Address>,
    ) -> Result<Restored, StoreError> {
        let entry = self.quarantined()?.into_iter().find(|entry| entry.id == id);
        let entry = entry.ok_or(StoreError::NotFound)?;
        let address = to.cloned().or(entry.owner).ok_or(StoreError::NoOwner)?;
        let account = self.find_account(&address)?.ok_or(StoreError::NotFound)?;
        let path = self.files.quarantined_path(id);
        let bytes = std::fs::read(&path)?;
        let restored = if self.holds(account, &bytes)? {
            Restored::AlreadyPresent
        } else {
            let message = NewMessage {
                bytes: &bytes,
                internal_date: modified_time(&path)?,
                flags: Flags::default(),
            };
            Restored::Delivered(self.deliver(self.inbox(account)?, message)?)
        };
        self.files.discard_quarantined(id)?;
        Ok(restored)
    }

    fn holds(&self, account: AccountId, bytes: &[u8]) -> Result<bool, StoreError> {
        let found: Option<i64> = self
            .connection
            .query_row(
                "SELECT 1 FROM messages JOIN folders ON folders.id = messages.folder_id
                 WHERE folders.account_id = ?1 AND messages.sha256 = ?2 LIMIT 1",
                params![account.0, sha256_hex(bytes)],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    fn inbox(&self, account: AccountId) -> Result<FolderId, StoreError> {
        self.folders(account)?
            .into_iter()
            .find(|folder| folder.name == "INBOX")
            .map(|folder| folder.id)
            .ok_or(StoreError::NotFound)
    }
}

fn modified_time(path: &std::path::Path) -> Result<i64, StoreError> {
    let modified = std::fs::metadata(path)?.modified()?;
    let seconds = modified
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    Ok(i64::try_from(seconds).unwrap_or(i64::MAX))
}
