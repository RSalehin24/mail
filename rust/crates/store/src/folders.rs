//! Folders: listing, creating, renaming and deleting them, and the UIDVALIDITY rule.
//!
//! The hierarchy is only in the names (`/` separates levels): a folder may exist without its
//! parent, and deleting a parent leaves its children (RFC 3501 section 6.3.4).

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{AccountId, Store, StoreError, reserve};

/// Folders every account starts with, with their IMAP special-use attribute. They cannot be
/// renamed or deleted, so clients can rely on them.
pub const SPECIAL_FOLDERS: [(&str, Option<&str>); 6] = [
    ("INBOX", None),
    ("Sent", Some("\\Sent")),
    ("Trash", Some("\\Trash")),
    ("Junk", Some("\\Junk")),
    ("Drafts", Some("\\Drafts")),
    ("Archive", Some("\\Archive")),
];

const DELIMITER: char = '/';
const MAX_NAME_BYTES: usize = 255;

/// Row id of a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderId(pub i64);

/// A mail folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// Row id.
    pub id: FolderId,
    /// IMAP name.
    pub name: String,
    /// IMAP special-use attribute, if any.
    pub special_use: Option<String>,
    /// Changes whenever UIDs could be reused.
    pub uidvalidity: u32,
    /// The UID the next message gets.
    pub uidnext: u32,
    /// Whether it is in the client's subscription list.
    pub subscribed: bool,
}

impl Store {
    /// The folders of an account, in creation order.
    pub fn folders(&self, account: AccountId) -> Result<Vec<Folder>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT id, name, special_use, uidvalidity, uidnext, subscribed FROM folders
             WHERE account_id = ?1 ORDER BY id",
        )?;
        let rows = statement.query_map([account.0], |row| {
            Ok(Folder {
                id: FolderId(row.get(0)?),
                name: row.get(1)?,
                special_use: row.get(2)?,
                uidvalidity: row.get(3)?,
                uidnext: row.get(4)?,
                subscribed: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The folder of an account with exactly this name.
    pub fn folder_id(
        &self,
        account: AccountId,
        name: &str,
    ) -> Result<Option<FolderId>, StoreError> {
        find(&self.connection, account, name)
    }

    /// Creates an empty folder.
    pub fn create_folder(
        &mut self,
        account: AccountId,
        name: &str,
        now: i64,
    ) -> Result<FolderId, StoreError> {
        let name = folder_name(name)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        require_account(&transaction, account)?;
        if find(&transaction, account, &name)?.is_some() {
            return Err(StoreError::FolderExists);
        }
        let folder = insert(&transaction, account, NewFolder::plain(&name, now))?;
        transaction.commit()?;
        Ok(folder)
    }

    /// Renames a folder and everything below it. UIDs and UIDVALIDITY stay as they are.
    pub fn rename_folder(
        &mut self,
        account: AccountId,
        from: &str,
        to: &str,
    ) -> Result<(), StoreError> {
        let from = changeable_name(from)?;
        let to = folder_name(to)?;
        if is_below(&to, &from) {
            return Err(StoreError::InvalidFolderName);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (folder, name) in renames(&transaction, account, (&from, &to))? {
            transaction.execute(
                "UPDATE folders SET name = ?1 WHERE id = ?2",
                params![name, folder.0],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Deletes a folder and its messages. Folders below it are kept. A file error comes after
    /// the folder is already gone: the files left behind are quarantined at the next start.
    pub fn delete_folder(&mut self, account: AccountId, name: &str) -> Result<(), StoreError> {
        let name = changeable_name(name)?;
        let files = reserve::retrying(&self.directory, || {
            delete_rows(&mut self.connection, account, &name)
        })?;
        // Rows first: a crash here leaves unrecorded files, which repair sets aside.
        self.files.remove_all(&files)
    }
}

/// Deletes a folder's rows and returns the files they recorded.
fn delete_rows(
    connection: &mut Connection,
    account: AccountId,
    name: &str,
) -> Result<Vec<String>, StoreError> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let folder = find(&transaction, account, name)?.ok_or(StoreError::NotFound)?;
    let files = transaction
        .prepare("SELECT file FROM messages WHERE folder_id = ?1")?
        .query_map([folder.0], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    transaction.execute("DELETE FROM folders WHERE id = ?1", [folder.0])?;
    transaction.commit()?;
    Ok(files)
}

/// What a folder row starts with.
pub(crate) struct NewFolder<'a> {
    pub(crate) name: &'a str,
    pub(crate) special_use: Option<&'a str>,
    pub(crate) now: i64,
}

impl<'a> NewFolder<'a> {
    fn plain(name: &'a str, now: i64) -> Self {
        Self {
            name,
            special_use: None,
            now,
        }
    }
}

pub(crate) fn insert(
    transaction: &Transaction<'_>,
    account: AccountId,
    folder: NewFolder<'_>,
) -> Result<FolderId, StoreError> {
    let uidvalidity = next_uidvalidity(transaction, folder.now)?;
    transaction.execute(
        "INSERT INTO folders (account_id, name, special_use, uidvalidity)
         VALUES (?1, ?2, ?3, ?4)",
        params![account.0, folder.name, folder.special_use, uidvalidity],
    )?;
    Ok(FolderId(transaction.last_insert_rowid()))
}

/// The accepted form of a client-supplied name; `INBOX` is matched without regard to case.
fn folder_name(text: &str) -> Result<String, StoreError> {
    let forbidden = |character: char| character.is_control() || matches!(character, '%' | '*');
    let acceptable = text.len() <= MAX_NAME_BYTES
        && !text.chars().any(forbidden)
        && text.split(DELIMITER).all(|level| !level.is_empty());
    if !acceptable {
        return Err(StoreError::InvalidFolderName);
    }
    let (first, rest) = text.split_at(text.find(DELIMITER).unwrap_or(text.len()));
    if first.eq_ignore_ascii_case("INBOX") {
        Ok(format!("INBOX{rest}"))
    } else {
        Ok(text.to_owned())
    }
}

fn changeable_name(text: &str) -> Result<String, StoreError> {
    let name = folder_name(text)?;
    if SPECIAL_FOLDERS.iter().any(|(special, _)| *special == name) {
        Err(StoreError::ProtectedFolder)
    } else {
        Ok(name)
    }
}

fn is_below(name: &str, parent: &str) -> bool {
    name.strip_prefix(parent)
        .is_some_and(|rest| rest.starts_with(DELIMITER))
}

/// The new name of every folder a rename moves, refused as a whole if any target is taken.
fn renames(
    connection: &Connection,
    account: AccountId,
    (from, to): (&str, &str),
) -> Result<Vec<(FolderId, String)>, StoreError> {
    let existing = connection
        .prepare("SELECT id, name FROM folders WHERE account_id = ?1")?
        .query_map([account.0], |row| {
            Ok((FolderId(row.get(0)?), row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut moved = Vec::new();
    for (folder, name) in &existing {
        if name != from && !is_below(name, from) {
            continue;
        }
        let target = format!("{to}{}", name.strip_prefix(from).unwrap_or_default());
        if target.len() > MAX_NAME_BYTES {
            return Err(StoreError::InvalidFolderName);
        }
        if existing.iter().any(|(_, taken)| *taken == target) {
            return Err(StoreError::FolderExists);
        }
        moved.push((*folder, target));
    }
    if moved.is_empty() {
        Err(StoreError::NotFound)
    } else {
        Ok(moved)
    }
}

fn find(
    connection: &Connection,
    account: AccountId,
    name: &str,
) -> Result<Option<FolderId>, StoreError> {
    let found = connection
        .query_row(
            "SELECT id FROM folders WHERE account_id = ?1 AND name = ?2",
            params![account.0, name],
            |row| row.get(0).map(FolderId),
        )
        .optional()?;
    Ok(found)
}

fn require_account(connection: &Connection, account: AccountId) -> Result<(), StoreError> {
    let found: Option<i64> = connection
        .query_row("SELECT 1 FROM accounts WHERE id = ?1", [account.0], |row| {
            row.get(0)
        })
        .optional()?;
    found.map(|_| ()).ok_or(StoreError::NotFound)
}

/// UIDVALIDITY values only ever increase, so a folder recreated within the same second
/// still gets a new value.
pub(crate) fn next_uidvalidity(transaction: &Transaction<'_>, now: i64) -> Result<u32, StoreError> {
    let last: Option<i64> = transaction
        .query_row(
            "SELECT value FROM meta WHERE key = 'uidvalidity'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let next = now
        .max(last.map_or(1, |value| value.saturating_add(1)))
        .max(1);
    let next = u32::try_from(next).map_err(|_| StoreError::UidExhausted)?;
    transaction.execute(
        "INSERT INTO meta (key, value) VALUES ('uidvalidity', ?1)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        [next],
    )?;
    Ok(next)
}
