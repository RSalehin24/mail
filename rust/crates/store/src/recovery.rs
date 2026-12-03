//! Deleted mailboxes (7.10, 00-INVENTORY 4.5, D-210): the deletion policy, an archive of the
//! mailbox taken and the mailbox removed while the store is held (so no mail can arrive in
//! between), the list of deleted mailboxes, expiry, and restore. The archive is an SQLite file
//! of the one mailbox; the caller seals it before it is written and opens it before restore.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use mailadmin_core::Address;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::accounts::{find, insert_account};
use crate::files::{create_private_directory, sync_directory};
use crate::folders::{self, NewFolder};
use crate::mailboxes::{Operation, Outcome, finish, repeated};
use crate::messages::{self, sha256_hex};
use crate::{Flags, NewMessage, Store, StoreError, reserve};

const ARCHIVE_DIRECTORY: &str = "archive";
const PRIVATE_FILE: u32 = 0o600;
/// The old admission limits: 32 MiB of mail and 2,000 messages.
const ARCHIVE_MAX_BYTES: i64 = 32 * 1024 * 1024;
const ARCHIVE_MAX_MESSAGES: usize = 2000;
const DELETE: &str = "delete";
/// The old policy holds at most 16 protected mailboxes.
const PROTECTED_MAX: usize = 16;

const ARCHIVE_SCHEMA: &str = "
CREATE TABLE account (address TEXT NOT NULL, display_name TEXT NOT NULL, notes TEXT NOT NULL);
CREATE TABLE folders (name TEXT PRIMARY KEY, special_use TEXT, subscribed INTEGER NOT NULL);
CREATE TABLE messages (
    folder TEXT NOT NULL, uid INTEGER NOT NULL, internal_date INTEGER NOT NULL,
    flags INTEGER NOT NULL, sha256 TEXT NOT NULL, body BLOB NOT NULL
);
CREATE TABLE keywords (folder TEXT NOT NULL, uid INTEGER NOT NULL, keyword TEXT NOT NULL);
";

/// What may be deleted and how (the old `recovery-policy.json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryPolicy {
    /// Raised by each change.
    pub revision: i64,
    /// Whether mailboxes may be deleted at all.
    pub enabled: bool,
    /// Whether deletion without an archive is allowed by the owner's policy.
    pub permanent_deletion_enabled: bool,
    /// `7_days`, `30_days`, `forever` or `none`.
    pub default_retention: String,
    /// Mailboxes that may not be deleted, with the owner's reason.
    pub protected: Vec<(String, String)>,
}

/// One deleted mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryRecord {
    /// Its identifier (a UUID).
    pub id: String,
    /// The address it had.
    pub email: String,
    /// `deleted`, `restored` or `removed`.
    pub state: String,
    /// The retention chosen.
    pub retention: String,
    /// Unix time it was deleted.
    pub deleted_at: i64,
    /// When its archive goes; `None` keeps it.
    pub deadline: Option<i64>,
    /// The policy revision it was deleted under.
    pub policy_revision: i64,
    /// The owner's name for it.
    pub display_name: String,
    /// Unix time of its last change.
    pub updated_at: i64,
}

impl RecoveryRecord {
    /// Whether it can still be restored at `now`.
    #[must_use]
    pub fn available(&self, now: i64) -> bool {
        self.state == "deleted" && self.deadline.is_none_or(|deadline| deadline > now)
    }
}

/// A deletion: the request, the record it leaves and the sealed archive.
#[derive(Debug, Clone, Copy)]
pub struct Deletion<'a> {
    /// The request and mailbox.
    pub operation: Operation<'a>,
    /// The new record's identifier (a UUID, also the archive's name).
    pub id: &'a str,
    /// `7_days`, `30_days` or `forever`.
    pub retention: &'a str,
    /// When the archive goes.
    pub deadline: Option<i64>,
    /// The policy revision the owner saw.
    pub policy_revision: i64,
}

const RECORD_COLUMNS: &str = "id, email, state, retention, deleted_at, deadline, \
                              policy_revision, display_name, updated_at";

impl Store {
    /// The deletion policy.
    pub fn recovery_policy(&self) -> Result<RecoveryPolicy, StoreError> {
        let mut policy = self.connection.query_row(
            "SELECT revision, enabled, permanent_deletion_enabled, default_retention
             FROM recovery_policy WHERE id = 1",
            [],
            |row| {
                Ok(RecoveryPolicy {
                    revision: row.get(0)?,
                    enabled: row.get(1)?,
                    permanent_deletion_enabled: row.get(2)?,
                    default_retention: row.get(3)?,
                    protected: Vec::new(),
                })
            },
        )?;
        let mut statement = self
            .connection
            .prepare("SELECT email, reason FROM recovery_protected ORDER BY email")?;
        policy.protected = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok(policy)
    }

    /// Replaces the policy if `policy.revision` is still current; returns the saved one.
    pub fn set_recovery_policy(
        &mut self,
        policy: &RecoveryPolicy,
    ) -> Result<RecoveryPolicy, StoreError> {
        if policy.protected.len() > PROTECTED_MAX {
            return Err(StoreError::InvalidPolicy);
        }
        let transaction = self.immediate()?;
        let changed = transaction.execute(
            "UPDATE recovery_policy SET revision = revision + 1, enabled = ?2,
             permanent_deletion_enabled = ?3, default_retention = ?4
             WHERE id = 1 AND revision = ?1",
            params![
                policy.revision,
                policy.enabled,
                policy.permanent_deletion_enabled,
                policy.default_retention
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::RevisionChanged);
        }
        transaction.execute("DELETE FROM recovery_protected", [])?;
        for (email, reason) in &policy.protected {
            transaction.execute(
                "INSERT INTO recovery_protected (email, reason) VALUES (?1, ?2)",
                params![email, reason],
            )?;
        }
        transaction.commit()?;
        self.recovery_policy()
    }

    /// One page of deleted mailboxes, newest first, and how many there are. Removed ones (whose
    /// archive is gone) are not listed.
    pub fn recovery_page(
        &self,
        (offset, limit): (i64, i64),
    ) -> Result<(Vec<RecoveryRecord>, i64), StoreError> {
        let total = self.connection.query_row(
            "SELECT count(*) FROM recovery_records WHERE state != 'removed'",
            [],
            |row| row.get(0),
        )?;
        let mut statement = self.connection.prepare(&format!(
            "SELECT {RECORD_COLUMNS} FROM recovery_records WHERE state != 'removed'
             ORDER BY deleted_at DESC, id LIMIT ?1 OFFSET ?2"
        ))?;
        let records = statement
            .query_map(params![limit, offset], record_from)?
            .collect::<Result<_, _>>()?;
        Ok((records, total))
    }

    /// One deleted mailbox.
    pub fn recovery_record(&self, id: &str) -> Result<Option<RecoveryRecord>, StoreError> {
        Ok(self
            .connection
            .query_row(
                &format!("SELECT {RECORD_COLUMNS} FROM recovery_records WHERE id = ?1"),
                [id],
                record_from,
            )
            .optional()?)
    }

    /// Whether `request_id` already deleted `address` (a repeat); another use is a conflict.
    pub fn deletion_repeated(&self, operation: &Operation<'_>) -> Result<bool, StoreError> {
        repeated(&self.connection, operation, DELETE)
    }

    /// The mailbox as an archive (plain; the caller seals it). Refuses one larger than the
    /// old limits. Call it and `delete_to_archive` while holding the store, so nothing changes
    /// in between.
    pub fn export_mailbox(&self, address: &Address, id: &str) -> Result<Vec<u8>, StoreError> {
        let account = find(&self.connection, address)?.ok_or(StoreError::NotFound)?;
        let directory = self.archive_directory()?;
        let path = directory.join(format!(".export-{id}"));
        let written = self.write_export(&path, (account.0, address));
        let bytes = written.and_then(|()| Ok(fs::read(&path)?));
        // The plain copy never stays, whatever happened.
        let _ = fs::remove_file(&path);
        bytes
    }

    fn write_export(
        &self,
        path: &Path,
        (account, address): (i64, &Address),
    ) -> Result<(), StoreError> {
        let _ = fs::remove_file(path);
        create_private_file(path)?;
        let mut archive = Connection::open(path)?;
        archive.execute_batch(ARCHIVE_SCHEMA)?;
        let transaction = archive.transaction()?;
        let (display_name, notes): (String, String) = self.connection.query_row(
            "SELECT display_name, notes FROM accounts WHERE id = ?1",
            [account],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        transaction.execute(
            "INSERT INTO account (address, display_name, notes) VALUES (?1, ?2, ?3)",
            params![address.as_str(), display_name, notes],
        )?;
        self.export_folders(&transaction, account)?;
        self.export_messages(&transaction, account)?;
        transaction.commit()?;
        Ok(())
    }

    fn export_folders(&self, archive: &Transaction<'_>, account: i64) -> Result<(), StoreError> {
        let mut statement = self
            .connection
            .prepare("SELECT name, special_use, subscribed FROM folders WHERE account_id = ?1")?;
        let rows = statement.query_map([account], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, bool>(2)?,
            ))
        })?;
        for row in rows {
            let (name, special_use, subscribed) = row?;
            archive.execute(
                "INSERT INTO folders (name, special_use, subscribed) VALUES (?1, ?2, ?3)",
                params![name, special_use, subscribed],
            )?;
        }
        Ok(())
    }

    fn export_messages(&self, archive: &Transaction<'_>, account: i64) -> Result<(), StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT messages.id, folders.name, messages.uid, messages.internal_date,
             messages.flags, messages.sha256, messages.file, messages.size
             FROM messages JOIN folders ON folders.id = messages.folder_id
             WHERE folders.account_id = ?1 ORDER BY folders.name, messages.uid",
        )?;
        let rows: Vec<ExportedRow> = statement
            .query_map([account], |row| {
                Ok(ExportedRow {
                    id: row.get(0)?,
                    folder: row.get(1)?,
                    uid: row.get(2)?,
                    internal_date: row.get(3)?,
                    flags: row.get(4)?,
                    sha256: row.get(5)?,
                    file: row.get(6)?,
                    size: row.get(7)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        let total: i64 = rows.iter().map(|row| row.size).sum();
        if rows.len() > ARCHIVE_MAX_MESSAGES || total > ARCHIVE_MAX_BYTES {
            return Err(StoreError::ArchiveTooLarge);
        }
        for row in &rows {
            let body = fs::read(self.files.path(&row.file))?;
            if sha256_hex(&body) != row.sha256 {
                return Err(StoreError::Corrupt);
            }
            archive.execute(
                "INSERT INTO messages (folder, uid, internal_date, flags, sha256, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    row.folder,
                    row.uid,
                    row.internal_date,
                    row.flags,
                    row.sha256,
                    body
                ],
            )?;
            self.export_keywords(archive, row)?;
        }
        Ok(())
    }

    fn export_keywords(
        &self,
        archive: &Transaction<'_>,
        row: &ExportedRow,
    ) -> Result<(), StoreError> {
        let mut statement = self
            .connection
            .prepare("SELECT keyword FROM keywords WHERE message_id = ?1")?;
        let keywords = statement.query_map([row.id], |found| found.get::<_, String>(0))?;
        for keyword in keywords {
            archive.execute(
                "INSERT INTO keywords (folder, uid, keyword) VALUES (?1, ?2, ?3)",
                params![row.folder, row.uid, keyword?],
            )?;
        }
        Ok(())
    }

    /// Writes the sealed archive, then in one transaction records the deletion and removes the
    /// mailbox (its rule and queued forwards go too); its files go last. A repeated request
    /// changes nothing.
    pub fn delete_to_archive(
        &mut self,
        deletion: &Deletion<'_>,
        sealed: &[u8],
    ) -> Result<Outcome, StoreError> {
        // A repeat must not touch the archive the first request wrote.
        if self.deletion_repeated(&deletion.operation)? {
            return Ok(Outcome::Repeated);
        }
        // An archive already there has no record (the repeat check found none): left by a
        // crash before the commit, so this request replaces it.
        let path = self
            .archive_directory()?
            .join(format!("{}.enc", deletion.id));
        write_synced(&path, sealed)?;
        let removed = reserve::retrying(&self.directory.clone(), || {
            remove_recorded(&mut self.connection, deletion)
        });
        let files = match removed {
            Ok(Some(files)) => files,
            Ok(None) => {
                let _ = fs::remove_file(&path);
                return Ok(Outcome::Repeated);
            }
            Err(error) => {
                let _ = fs::remove_file(&path);
                return Err(error);
            }
        };
        let address = deletion.operation.address;
        self.cancel_forwards(address.as_str())?;
        self.files.remove_all(&files)?;
        self.files.remove_empty_mailbox(address.as_str())?;
        Ok(Outcome::Done)
    }

    /// The record and its sealed archive, if it can still be restored at `now`.
    pub fn recovery_archive(
        &self,
        id: &str,
        now: i64,
    ) -> Result<(RecoveryRecord, Vec<u8>), StoreError> {
        let record = self.recovery_record(id)?.ok_or(StoreError::NotFound)?;
        if !record.available(now) {
            return Err(StoreError::RecoveryUnavailable);
        }
        let sealed = fs::read(self.archive_path(id))?;
        Ok((record, sealed))
    }

    /// Puts a deleted mailbox back from its opened archive, without a password (the owner sets
    /// one in the dashboard, D-210), with new UIDs under new UIDVALIDITYs. All or nothing.
    pub fn restore_mailbox(
        &mut self,
        id: &str,
        plain: &[u8],
        now: i64,
    ) -> Result<Address, StoreError> {
        let record = self.recovery_record(id)?.ok_or(StoreError::NotFound)?;
        if !record.available(now) {
            return Err(StoreError::RecoveryUnavailable);
        }
        let archive = self.read_archive(id, plain)?;
        let address = Address::parse(&archive.address).map_err(|_| StoreError::Corrupt)?;
        if address.as_str() != record.email {
            return Err(StoreError::Corrupt);
        }
        if find(&self.connection, &address)?.is_some() {
            return Err(StoreError::AccountExists);
        }
        let mut published = Vec::with_capacity(archive.messages.len());
        let restored = self
            .publish_bodies(&address, &archive, &mut published)
            .and_then(|()| self.record_restore((id, &address), (&archive, &published), now));
        if restored.is_err() {
            for file in &published {
                self.discard(file);
            }
            let _ = self.files.remove_empty_mailbox(address.as_str());
            return restored.map(|()| address);
        }
        let _ = fs::remove_file(self.archive_path(id));
        Ok(address)
    }

    /// Removes the archives whose deadline has passed; returns how many went.
    pub fn expire_archives(&mut self, now: i64) -> Result<usize, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT id FROM recovery_records
             WHERE state = 'deleted' AND deadline IS NOT NULL AND deadline <= ?1",
        )?;
        let expired: Vec<String> = statement
            .query_map([now], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        drop(statement);
        for id in &expired {
            match fs::remove_file(self.archive_path(id)) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into());
                }
                _ => {}
            }
            self.connection.execute(
                "UPDATE recovery_records SET state = 'removed', updated_at = ?2 WHERE id = ?1",
                params![id, now],
            )?;
        }
        Ok(expired.len())
    }

    /// At startup: removes what a crash left in `archive/`: plain temporary copies (with their
    /// SQLite side files), unfinished writes, and archives without a `deleted` record. Returns
    /// how many entries went.
    pub(crate) fn repair_archives(&mut self) -> Result<usize, StoreError> {
        let directory = self.directory.join(ARCHIVE_DIRECTORY);
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error.into()),
        };
        let mut removed = 0;
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let kept = match name.strip_suffix(".enc") {
                Some(id) if !id.starts_with('.') => self
                    .recovery_record(id)?
                    .is_some_and(|record| record.state == "deleted"),
                _ => false,
            };
            if !kept && entry.file_type()?.is_file() {
                fs::remove_file(entry.path())?;
                removed += 1;
            }
        }
        if removed > 0 {
            sync_directory(&directory)?;
        }
        Ok(removed)
    }

    fn archive_directory(&self) -> Result<PathBuf, StoreError> {
        let directory = self.directory.join(ARCHIVE_DIRECTORY);
        create_private_directory(&directory)?;
        Ok(directory)
    }

    fn archive_path(&self, id: &str) -> PathBuf {
        self.directory
            .join(ARCHIVE_DIRECTORY)
            .join(format!("{id}.enc"))
    }

    /// The opened archive's contents, read through a private temporary file.
    fn read_archive(&self, id: &str, plain: &[u8]) -> Result<Archive, StoreError> {
        let path = self.archive_directory()?.join(format!(".restore-{id}"));
        let _ = fs::remove_file(&path);
        // A plain copy that is removed right after: nothing gained by forcing it to disk.
        let read = write_private(&path, plain).and_then(|()| Archive::read(&path));
        let _ = fs::remove_file(&path);
        read
    }

    fn publish_bodies(
        &mut self,
        address: &Address,
        archive: &Archive,
        published: &mut Vec<String>,
    ) -> Result<(), StoreError> {
        for message in &archive.messages {
            let staged = self.files.stage(&message.body)?;
            published.push(self.files.publish(&staged, address.as_str())?);
        }
        Ok(())
    }

    fn record_restore(
        &mut self,
        (id, address): (&str, &Address),
        (archive, files): (&Archive, &[String]),
        now: i64,
    ) -> Result<(), StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let account = insert_account(&transaction, address, now)?;
        transaction.execute(
            "UPDATE accounts SET display_name = ?2, notes = ?3 WHERE id = ?1",
            params![account.0, archive.display_name, archive.notes],
        )?;
        for folder in &archive.folders {
            restore_folder(&transaction, account, folder, now)?;
        }
        for (message, file) in archive.messages.iter().zip(files) {
            restore_message(&transaction, (account, file), message)?;
        }
        transaction.execute(
            "UPDATE recovery_records SET state = 'restored', updated_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        transaction.commit()?;
        Ok(())
    }
}

/// A message row while it is exported.
struct ExportedRow {
    id: i64,
    folder: String,
    uid: i64,
    internal_date: i64,
    flags: u8,
    sha256: String,
    file: String,
    size: i64,
}

/// An opened archive in memory (at most the admission limits).
struct Archive {
    address: String,
    display_name: String,
    notes: String,
    folders: Vec<ArchivedFolder>,
    messages: Vec<ArchivedMessage>,
}

struct ArchivedFolder {
    name: String,
    special_use: Option<String>,
    subscribed: bool,
}

struct ArchivedMessage {
    folder: String,
    internal_date: i64,
    flags: u8,
    keywords: Vec<String>,
    body: Vec<u8>,
}

impl Archive {
    fn read(path: &Path) -> Result<Self, StoreError> {
        let archive = Connection::open(path)?;
        let (address, display_name, notes) = archive.query_row(
            "SELECT address, display_name, notes FROM account",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let folders = archive
            .prepare("SELECT name, special_use, subscribed FROM folders ORDER BY name")?
            .query_map([], |row| {
                Ok(ArchivedFolder {
                    name: row.get(0)?,
                    special_use: row.get(1)?,
                    subscribed: row.get(2)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        let messages = read_messages(&archive)?;
        Ok(Self {
            address,
            display_name,
            notes,
            folders,
            messages,
        })
    }
}

fn read_messages(archive: &Connection) -> Result<Vec<ArchivedMessage>, StoreError> {
    let mut statement = archive.prepare(
        "SELECT folder, uid, internal_date, flags, sha256, body FROM messages
         ORDER BY folder, uid",
    )?;
    let mut keywords = archive
        .prepare("SELECT keyword FROM keywords WHERE folder = ?1 AND uid = ?2 ORDER BY keyword")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, u8>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Vec<u8>>(5)?,
        ))
    })?;
    let mut messages = Vec::new();
    for row in rows {
        let (folder, uid, internal_date, flags, sha256, body) = row?;
        if sha256_hex(&body) != sha256 || messages.len() >= ARCHIVE_MAX_MESSAGES {
            return Err(StoreError::Corrupt);
        }
        let words = keywords
            .query_map(params![folder, uid], |found| found.get(0))?
            .collect::<Result<_, _>>()?;
        messages.push(ArchivedMessage {
            folder,
            internal_date,
            flags,
            keywords: words,
            body,
        });
    }
    Ok(messages)
}

/// Removes the mailbox's rows and records the deletion in one transaction; `None` when the
/// request was done before. Returns the files the rows recorded.
fn remove_recorded(
    connection: &mut Connection,
    deletion: &Deletion<'_>,
) -> Result<Option<Vec<String>>, StoreError> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let operation = &deletion.operation;
    if repeated(&transaction, operation, DELETE)? {
        return Ok(None);
    }
    let address = operation.address;
    let account = find(&transaction, address)?.ok_or(StoreError::NotFound)?;
    let display_name: String = transaction.query_row(
        "SELECT display_name FROM accounts WHERE id = ?1",
        [account.0],
        |row| row.get(0),
    )?;
    let files = transaction
        .prepare(
            "SELECT messages.file FROM messages
             JOIN folders ON folders.id = messages.folder_id WHERE folders.account_id = ?1",
        )?
        .query_map([account.0], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    transaction.execute("DELETE FROM accounts WHERE id = ?1", [account.0])?;
    transaction.execute(
        "DELETE FROM forwarding_rules WHERE address = ?1",
        [address.as_str()],
    )?;
    transaction.execute(
        &format!(
            "INSERT INTO recovery_records ({RECORD_COLUMNS})
             VALUES (?1, ?2, 'deleted', ?3, ?4, ?5, ?6, ?7, ?4)"
        ),
        params![
            deletion.id,
            address.as_str(),
            deletion.retention,
            operation.now,
            deletion.deadline,
            deletion.policy_revision,
            display_name
        ],
    )?;
    finish(transaction, operation, DELETE)?;
    Ok(Some(files))
}

fn restore_folder(
    transaction: &Transaction<'_>,
    account: crate::AccountId,
    folder: &ArchivedFolder,
    now: i64,
) -> Result<(), StoreError> {
    let existing: Option<i64> = transaction
        .query_row(
            "SELECT id FROM folders WHERE account_id = ?1 AND name = ?2",
            params![account.0, folder.name],
            |row| row.get(0),
        )
        .optional()?;
    let id = match existing {
        Some(id) => id,
        None => {
            let new = NewFolder {
                name: &folder.name,
                special_use: folder.special_use.as_deref(),
                now,
            };
            folders::insert(transaction, account, new)?.0
        }
    };
    transaction.execute(
        "UPDATE folders SET subscribed = ?2 WHERE id = ?1",
        params![id, folder.subscribed],
    )?;
    Ok(())
}

fn restore_message(
    transaction: &Transaction<'_>,
    (account, file): (crate::AccountId, &str),
    message: &ArchivedMessage,
) -> Result<(), StoreError> {
    let folder: i64 = transaction
        .query_row(
            "SELECT id FROM folders WHERE account_id = ?1 AND name = ?2",
            params![account.0, message.folder],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(StoreError::Corrupt)?;
    let new = NewMessage {
        bytes: &message.body,
        internal_date: message.internal_date,
        flags: Flags(message.flags),
    };
    let uid = messages::insert(transaction, (crate::FolderId(folder), file), new)?;
    for keyword in &message.keywords {
        transaction.execute(
            "INSERT OR IGNORE INTO keywords (message_id, keyword)
             SELECT id, ?3 FROM messages WHERE folder_id = ?1 AND uid = ?2",
            params![folder, uid.0, keyword],
        )?;
    }
    Ok(())
}

fn record_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<RecoveryRecord> {
    Ok(RecoveryRecord {
        id: row.get(0)?,
        email: row.get(1)?,
        state: row.get(2)?,
        retention: row.get(3)?,
        deleted_at: row.get(4)?,
        deadline: row.get(5)?,
        policy_revision: row.get(6)?,
        display_name: row.get(7)?,
        updated_at: row.get(8)?,
    })
}

fn create_private_file(path: &Path) -> Result<fs::File, StoreError> {
    Ok(OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_FILE)
        .open(path)?)
}

/// Writes `bytes` to a new private file at `path`, unsynced.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let mut file = create_private_file(path)?;
    file.write_all(bytes).map_err(|error| {
        let _ = fs::remove_file(path);
        error.into()
    })
}

/// Writes `bytes` to a new private file at `path` through a temporary name, synced.
fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let temporary = path.with_extension("partial");
    let _ = fs::remove_file(&temporary);
    let mut file = create_private_file(&temporary)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&temporary, path));
    if let Err(error) = written {
        let _ = fs::remove_file(&temporary);
        return Err(error.into());
    }
    if let Some(directory) = path.parent() {
        sync_directory(directory)?;
    }
    Ok(())
}
