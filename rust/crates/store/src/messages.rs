//! Delivering, reading, flagging and removing messages.

use aws_lc_rs::digest;
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::{FolderId, Store, StoreError};

/// A message's number within its folder; never reused while UIDVALIDITY stays the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Uid(pub u32);

/// The IMAP system flags, stored as bits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags(pub u8);

impl Flags {
    /// `\Seen`
    pub const SEEN: Self = Self(1);
    /// `\Answered`
    pub const ANSWERED: Self = Self(2);
    /// `\Flagged`
    pub const FLAGGED: Self = Self(4);
    /// `\Deleted`
    pub const DELETED: Self = Self(8);
    /// `\Draft`
    pub const DRAFT: Self = Self(16);

    /// Both sets together.
    #[must_use]
    pub fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether every flag of `other` is set.
    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// A message to store.
#[derive(Debug, Clone, Copy)]
pub struct NewMessage<'a> {
    /// The raw message exactly as received, trace headers included.
    pub bytes: &'a [u8],
    /// Unix time shown as the IMAP internal date.
    pub internal_date: i64,
    /// Initial flags.
    pub flags: Flags,
}

/// The index entry of a stored message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Number within the folder.
    pub uid: Uid,
    /// Length in bytes.
    pub size: u64,
    /// IMAP internal date (Unix time).
    pub internal_date: i64,
    /// System flags.
    pub flags: Flags,
    /// Relative file name below the mail directory.
    pub(crate) file: String,
}

impl Store {
    /// Stores a message durably. When this returns, the message survives a crash.
    pub fn deliver(
        &mut self,
        folder: FolderId,
        message: NewMessage<'_>,
    ) -> Result<Uid, StoreError> {
        let account = self.account_of(folder)?;
        let staged = self.files.stage(message.bytes)?;
        let file = self.files.publish(&staged, account)?;
        let recorded = self.record(folder, &file, message);
        if recorded.is_err() {
            // Never acknowledged, so the file must not stay.
            self.files.remove(&file)?;
        }
        recorded
    }

    /// Step 3 of a delivery: the index row, which takes the folder's next UID.
    pub(crate) fn record(
        &mut self,
        folder: FolderId,
        file: &str,
        message: NewMessage<'_>,
    ) -> Result<Uid, StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let uid: u32 = transaction.query_row(
            "SELECT uidnext FROM folders WHERE id = ?1",
            [folder.0],
            |row| row.get(0),
        )?;
        let following = uid.checked_add(1).ok_or(StoreError::UidExhausted)?;
        let size = i64::try_from(message.bytes.len()).unwrap_or(i64::MAX);
        transaction.execute(
            "INSERT INTO messages (folder_id, uid, file, size, internal_date, flags, sha256)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                folder.0,
                uid,
                file,
                size,
                message.internal_date,
                message.flags.0,
                sha256_hex(message.bytes)
            ],
        )?;
        transaction.execute(
            "UPDATE folders SET uidnext = ?1 WHERE id = ?2",
            params![following, folder.0],
        )?;
        transaction.commit()?;
        Ok(Uid(uid))
    }

    /// The messages of a folder in UID order.
    pub fn messages(&self, folder: FolderId) -> Result<Vec<Message>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT uid, size, internal_date, flags, file FROM messages
             WHERE folder_id = ?1 ORDER BY uid",
        )?;
        let rows = statement.query_map([folder.0], |row| {
            Ok(Message {
                uid: Uid(row.get(0)?),
                size: row.get::<_, i64>(1)?.unsigned_abs(),
                internal_date: row.get(2)?,
                flags: Flags(row.get(3)?),
                file: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The raw bytes of one message.
    pub fn read(&self, folder: FolderId, uid: Uid) -> Result<Vec<u8>, StoreError> {
        Ok(std::fs::read(self.files.path(&self.file_of(folder, uid)?))?)
    }

    /// Replaces the system flags of a message.
    pub fn set_flags(
        &mut self,
        folder: FolderId,
        uid: Uid,
        flags: Flags,
    ) -> Result<(), StoreError> {
        let changed = self.connection.execute(
            "UPDATE messages SET flags = ?1 WHERE folder_id = ?2 AND uid = ?3",
            params![flags.0, folder.0, uid.0],
        )?;
        if changed == 0 {
            Err(StoreError::NotFound)
        } else {
            Ok(())
        }
    }

    /// Removes one message. The row goes first: a crash in between leaves only an unrecorded
    /// file, which startup repair deletes.
    pub fn remove(&mut self, folder: FolderId, uid: Uid) -> Result<(), StoreError> {
        let file = self.file_of(folder, uid)?;
        self.connection.execute(
            "DELETE FROM messages WHERE folder_id = ?1 AND uid = ?2",
            params![folder.0, uid.0],
        )?;
        self.files.remove(&file)
    }

    fn file_of(&self, folder: FolderId, uid: Uid) -> Result<String, StoreError> {
        self.connection
            .query_row(
                "SELECT file FROM messages WHERE folder_id = ?1 AND uid = ?2",
                params![folder.0, uid.0],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)
    }

    pub(crate) fn account_of(&self, folder: FolderId) -> Result<i64, StoreError> {
        self.connection
            .query_row(
                "SELECT account_id FROM folders WHERE id = ?1",
                [folder.0],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let hash = digest::digest(&digest::SHA256, bytes);
    hash.as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
