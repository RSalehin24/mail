//! Delivering, reading, flagging and removing messages.

use aws_lc_rs::digest;
use mailadmin_core::hex;
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{FolderId, Store, StoreError, reserve};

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
    /// User keywords, sorted.
    pub keywords: Vec<String>,
    /// Relative file name below the mail directory.
    pub(crate) file: String,
}

#[cfg(fuzzing)]
impl Message {
    /// An index entry without a file, for the fuzz targets.
    #[must_use]
    pub fn for_fuzzing(uid: Uid, size: u64, flags: Flags) -> Self {
        Self {
            uid,
            size,
            internal_date: 0,
            flags,
            keywords: Vec::new(),
            file: String::new(),
        }
    }
}

impl Store {
    /// Stores a message durably. When this returns, the message survives a crash.
    pub fn deliver(
        &mut self,
        folder: FolderId,
        message: NewMessage<'_>,
    ) -> Result<Uid, StoreError> {
        let uids = self.deliver_copies(&[folder], message)?;
        uids.first().copied().ok_or(StoreError::NotFound)
    }

    /// Stores one copy of the message in each folder, durably and all or none: a sender that
    /// retries after a failure cannot leave some recipients with two.
    pub fn deliver_copies(
        &mut self,
        folders: &[FolderId],
        message: NewMessage<'_>,
    ) -> Result<Vec<Uid>, StoreError> {
        let mut copies = Vec::new();
        let recorded = self
            .publish_copies(folders, message.bytes, &mut copies)
            .and_then(|()| self.record(&copies, message));
        if recorded.is_err() {
            for (_, file) in &copies {
                self.discard(file);
            }
        }
        recorded
    }

    /// Steps 1 and 2: one synced file per folder, noted in `copies` as soon as it exists.
    fn publish_copies(
        &mut self,
        folders: &[FolderId],
        bytes: &[u8],
        copies: &mut Vec<(FolderId, String)>,
    ) -> Result<(), StoreError> {
        for folder in folders {
            let mailbox = self.mailbox_of(*folder)?;
            let staged = self.files.stage(bytes)?;
            copies.push((*folder, self.files.publish(&staged, &mailbox)?));
        }
        Ok(())
    }

    /// Cleans up after a delivery whose row could not be written. A failed commit can still be
    /// replayed from the log, so the file goes only once the row is durably gone; if that
    /// cannot be confirmed the file stays, and repair deals with it.
    pub(crate) fn discard(&mut self, file: &str) {
        if self.forget(file).is_ok() {
            // The delivery already failed; a file left here is quarantined at the next start.
            let _ = self.files.remove(file);
        }
    }

    /// Deletes any row for `file` in a commit that always writes. Deleting nothing writes
    /// nothing, which would not prove that the log moved past the failed commit.
    fn forget(&mut self, file: &str) -> Result<(), StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute("DELETE FROM messages WHERE file = ?1", [file])?;
        transaction.execute(
            "INSERT INTO meta (key, value) VALUES ('discarded', 1)
             ON CONFLICT (key) DO UPDATE SET value = value + 1",
            [],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Step 3 of a delivery: the index rows, in one transaction.
    fn record(
        &mut self,
        copies: &[(FolderId, String)],
        message: NewMessage<'_>,
    ) -> Result<Vec<Uid>, StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut uids = Vec::with_capacity(copies.len());
        for (folder, file) in copies {
            uids.push(insert(&transaction, (*folder, file), message)?);
        }
        transaction.commit()?;
        Ok(uids)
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
                keywords: Vec::new(),
                file: row.get(4)?,
            })
        })?;
        let mut messages = rows.collect::<Result<Vec<_>, _>>()?;
        self.add_keywords(folder, &mut messages)?;
        Ok(messages)
    }

    /// Fills in the keywords; `messages` is in UID order.
    fn add_keywords(&self, folder: FolderId, messages: &mut [Message]) -> Result<(), StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT messages.uid, keywords.keyword FROM keywords
             JOIN messages ON messages.id = keywords.message_id
             WHERE messages.folder_id = ?1 ORDER BY messages.uid, keywords.keyword",
        )?;
        let rows = statement.query_map([folder.0], |row| {
            Ok((Uid(row.get(0)?), row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (uid, keyword) = row?;
            if let Ok(at) = messages.binary_search_by_key(&uid, |message| message.uid)
                && let Some(message) = messages.get_mut(at)
            {
                message.keywords.push(keyword);
            }
        }
        Ok(())
    }

    /// The index entry of one message, without listing the folder.
    pub fn message(&self, folder: FolderId, uid: Uid) -> Result<Option<Message>, StoreError> {
        let found = self
            .connection
            .query_row(
                "SELECT size, internal_date, flags, file, id FROM messages
                 WHERE folder_id = ?1 AND uid = ?2",
                params![folder.0, uid.0],
                |row| {
                    let message = Message {
                        uid,
                        size: row.get::<_, i64>(0)?.unsigned_abs(),
                        internal_date: row.get(1)?,
                        flags: Flags(row.get(2)?),
                        keywords: Vec::new(),
                        file: row.get(3)?,
                    };
                    Ok((message, row.get::<_, i64>(4)?))
                },
            )
            .optional()?;
        let Some((mut message, id)) = found else {
            return Ok(None);
        };
        message.keywords = self
            .connection
            .prepare("SELECT keyword FROM keywords WHERE message_id = ?1 ORDER BY keyword")?
            .query_map([id], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(Some(message))
    }

    /// The raw bytes of one message, checked against the recorded checksum.
    pub fn read(&self, folder: FolderId, uid: Uid) -> Result<Vec<u8>, StoreError> {
        let (file, expected): (String, String) = self
            .connection
            .query_row(
                "SELECT file, sha256 FROM messages WHERE folder_id = ?1 AND uid = ?2",
                params![folder.0, uid.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        let bytes = std::fs::read(self.files.path(&file))?;
        if sha256_hex(&bytes) == expected {
            Ok(bytes)
        } else {
            Err(StoreError::Corrupt)
        }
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
    /// file, which startup repair quarantines.
    pub fn remove(&mut self, folder: FolderId, uid: Uid) -> Result<(), StoreError> {
        let file = self.file_of(folder, uid)?;
        reserve::retrying(&self.directory, || {
            self.connection.execute(
                "DELETE FROM messages WHERE folder_id = ?1 AND uid = ?2",
                params![folder.0, uid.0],
            )?;
            Ok(())
        })?;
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

    /// The address of the account a folder belongs to.
    pub(crate) fn mailbox_of(&self, folder: FolderId) -> Result<String, StoreError> {
        self.connection
            .query_row(
                "SELECT accounts.address FROM folders
                 JOIN accounts ON accounts.id = folders.account_id WHERE folders.id = ?1",
                [folder.0],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)
    }
}

/// Writes one message row, which takes the folder's next UID.
fn insert(
    transaction: &Transaction<'_>,
    (folder, file): (FolderId, &str),
    message: NewMessage<'_>,
) -> Result<Uid, StoreError> {
    let uid = next_uid(transaction, folder)?;
    let size = i64::try_from(message.bytes.len()).unwrap_or(i64::MAX);
    transaction.execute(
        "INSERT INTO messages (folder_id, uid, file, size, internal_date, flags, sha256)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            folder.0,
            uid.0,
            file,
            size,
            message.internal_date,
            message.flags.0,
            sha256_hex(message.bytes)
        ],
    )?;
    Ok(uid)
}

/// Takes the folder's next UID.
pub(crate) fn next_uid(transaction: &Transaction<'_>, folder: FolderId) -> Result<Uid, StoreError> {
    let uid: u32 = transaction
        .query_row(
            "SELECT uidnext FROM folders WHERE id = ?1",
            [folder.0],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(StoreError::NotFound)?;
    let following = uid.checked_add(1).ok_or(StoreError::UidExhausted)?;
    transaction.execute(
        "UPDATE folders SET uidnext = ?1 WHERE id = ?2",
        params![following, folder.0],
    )?;
    Ok(Uid(uid))
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, bytes).as_ref())
}
