//! Domains, accounts and folders.

use mailadmin_core::{Address, is_domain};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{Store, StoreError};

/// Folders every account starts with, with their IMAP special-use attribute.
pub const SPECIAL_FOLDERS: [(&str, Option<&str>); 6] = [
    ("INBOX", None),
    ("Sent", Some("\\Sent")),
    ("Trash", Some("\\Trash")),
    ("Junk", Some("\\Junk")),
    ("Drafts", Some("\\Drafts")),
    ("Archive", Some("\\Archive")),
];

/// Row id of an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountId(pub i64);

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
}

impl Store {
    /// Adds the primary domain; a second call with the same name changes nothing.
    pub fn ensure_primary_domain(&mut self, name: &str, now: i64) -> Result<(), StoreError> {
        let name = name.to_ascii_lowercase();
        if !is_domain(&name) {
            return Err(StoreError::InvalidDomain);
        }
        self.connection.execute(
            "INSERT INTO domains (name, is_primary, state, inbound, created)
             VALUES (?1, 1, 'active', 'cloudflare', ?2) ON CONFLICT (name) DO NOTHING",
            params![name, now],
        )?;
        Ok(())
    }

    /// Creates an account with its six folders in one transaction.
    pub fn create_account(&mut self, address: &Address, now: i64) -> Result<AccountId, StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        require_domain(&transaction, address.domain())?;
        if find(&transaction, address)?.is_some() {
            return Err(StoreError::AccountExists);
        }
        transaction.execute(
            "INSERT INTO accounts (address, domain, created, updated) VALUES (?1, ?2, ?3, ?3)",
            params![address.as_str(), address.domain(), now],
        )?;
        let account = AccountId(transaction.last_insert_rowid());
        for (name, special_use) in SPECIAL_FOLDERS {
            let uidvalidity = next_uidvalidity(&transaction, now)?;
            transaction.execute(
                "INSERT INTO folders (account_id, name, special_use, uidvalidity)
                 VALUES (?1, ?2, ?3, ?4)",
                params![account.0, name, special_use, uidvalidity],
            )?;
        }
        transaction.commit()?;
        Ok(account)
    }

    /// Looks an account up by address.
    pub fn find_account(&self, address: &Address) -> Result<Option<AccountId>, StoreError> {
        find(&self.connection, address)
    }

    /// The folders of an account, in creation order.
    pub fn folders(&self, account: AccountId) -> Result<Vec<Folder>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT id, name, special_use, uidvalidity, uidnext FROM folders
             WHERE account_id = ?1 ORDER BY id",
        )?;
        let rows = statement.query_map([account.0], |row| {
            Ok(Folder {
                id: FolderId(row.get(0)?),
                name: row.get(1)?,
                special_use: row.get(2)?,
                uidvalidity: row.get(3)?,
                uidnext: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

fn require_domain(transaction: &Transaction<'_>, domain: &str) -> Result<(), StoreError> {
    let found: Option<i64> = transaction
        .query_row("SELECT 1 FROM domains WHERE name = ?1", [domain], |row| {
            row.get(0)
        })
        .optional()?;
    found.map(|_| ()).ok_or(StoreError::UnknownDomain)
}

fn find(
    connection: &rusqlite::Connection,
    address: &Address,
) -> Result<Option<AccountId>, StoreError> {
    let found = connection
        .query_row(
            "SELECT id FROM accounts WHERE address = ?1",
            [address.as_str()],
            |row| row.get(0).map(AccountId),
        )
        .optional()?;
    Ok(found)
}

/// UIDVALIDITY values only ever increase, so a folder recreated within the same second
/// still gets a new value.
fn next_uidvalidity(transaction: &Transaction<'_>, now: i64) -> Result<u32, StoreError> {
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
