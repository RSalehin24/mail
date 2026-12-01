//! Domains and accounts.

use mailadmin_core::{Address, is_domain};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::folders::{self, NewFolder};
use crate::{SPECIAL_FOLDERS, Store, StoreError};

/// Row id of an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountId(pub i64);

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
            let folder = NewFolder {
                name,
                special_use,
                now,
            };
            folders::insert(&transaction, account, folder)?;
        }
        transaction.commit()?;
        Ok(account)
    }

    /// Looks an account up by address.
    pub fn find_account(&self, address: &Address) -> Result<Option<AccountId>, StoreError> {
        find(&self.connection, address)
    }

    /// Removes the account, its folders and its mail for good. Keeping an archive first is the
    /// caller's job.
    pub fn delete_account(&mut self, address: &Address) -> Result<(), StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let account = find(&transaction, address)?.ok_or(StoreError::NotFound)?;
        let files = transaction
            .prepare(
                "SELECT messages.file FROM messages
                 JOIN folders ON folders.id = messages.folder_id WHERE folders.account_id = ?1",
            )?
            .query_map([account.0], |row| row.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        transaction.execute("DELETE FROM accounts WHERE id = ?1", [account.0])?;
        transaction.commit()?;
        // Rows first: a crash here leaves unrecorded files, which repair sets aside.
        self.files.remove_all(&files)?;
        self.files.remove_empty_mailbox(address.as_str())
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
