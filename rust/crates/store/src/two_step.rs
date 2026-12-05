//! Mailbox users' two-step sign-in (R9 10.5, D-261). The TOTP secret is sealed by the caller;
//! recovery codes and app passwords are random and long, so a plain SHA-256 is enough to keep
//! them unreadable (`secret_hash`). While two-step sign-in is on, mail apps sign in with an app
//! password instead of the normal one.

use aws_lc_rs::digest::{SHA256, digest};
use mailadmin_core::Address;
use rusqlite::{OptionalExtension, params};

use crate::{AccountId, Store, StoreError};

/// One account's TOTP state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TwoStep {
    /// The secret, sealed by the caller.
    pub sealed_secret: String,
    /// Offered only (`false`) until the first code confirms it.
    pub enabled: bool,
    /// The last time step used, so no code works twice.
    pub last_step: i64,
}

/// An app password as listed (never its value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPassword {
    /// Row id.
    pub id: i64,
    /// The device or app it is for.
    pub name: String,
    /// When it was made.
    pub created: i64,
    /// When a mail app last signed in with it.
    pub last_used: Option<i64>,
}

/// The stored form of a long random secret (a recovery code or an app password).
#[must_use]
pub fn secret_hash(secret: &str) -> String {
    mailadmin_core::hex(digest(&SHA256, secret.as_bytes()).as_ref())
}

impl Store {
    /// The account's TOTP state, if it has one (offered or enabled).
    pub fn two_step(&self, account: AccountId) -> Result<Option<TwoStep>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT sealed_secret, enabled, last_step FROM account_two_step WHERE account_id = ?1",
                [account.0],
                |row| {
                    Ok(TwoStep {
                        sealed_secret: row.get(0)?,
                        enabled: row.get::<_, i64>(1)? == 1,
                        last_step: row.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    /// Offers a new secret; refused (`RequestConflict`) while one is enabled.
    pub fn offer_two_step(
        &mut self,
        account: AccountId,
        sealed_secret: &str,
        now: i64,
    ) -> Result<(), StoreError> {
        let changed = self.connection.execute(
            "INSERT INTO account_two_step (account_id, sealed_secret, enabled, last_step, updated)
             VALUES (?1, ?2, 0, 0, ?3)
             ON CONFLICT (account_id) DO UPDATE SET sealed_secret = ?2, last_step = 0, updated = ?3
             WHERE enabled = 0",
            params![account.0, sealed_secret, now],
        )?;
        if changed == 0 {
            return Err(StoreError::RequestConflict);
        }
        Ok(())
    }

    /// Turns the offered secret on at time step `step` with these recovery code hashes.
    pub fn enable_two_step(
        &mut self,
        account: AccountId,
        (step, code_hashes): (i64, &[String]),
        now: i64,
    ) -> Result<(), StoreError> {
        let transaction = self.immediate()?;
        let changed = transaction.execute(
            "UPDATE account_two_step SET enabled = 1, last_step = ?2, updated = ?3
             WHERE account_id = ?1 AND enabled = 0",
            params![account.0, step, now],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        replace_codes(&transaction, account, code_hashes)?;
        transaction.commit()?;
        Ok(())
    }

    /// New recovery codes for an account with two-step sign-in on (the old ones stop working).
    pub fn replace_recovery_codes(
        &mut self,
        account: AccountId,
        code_hashes: &[String],
    ) -> Result<(), StoreError> {
        let transaction = self.immediate()?;
        replace_codes(&transaction, account, code_hashes)?;
        transaction.commit()?;
        Ok(())
    }

    /// Takes time step `step` for a code; `false` when it (or a later one) was already used.
    pub fn use_two_step_step(&mut self, account: AccountId, step: i64) -> Result<bool, StoreError> {
        let changed = self.connection.execute(
            "UPDATE account_two_step SET last_step = ?2 WHERE account_id = ?1 AND enabled = 1 AND last_step < ?2",
            params![account.0, step],
        )?;
        Ok(changed == 1)
    }

    /// Uses up one recovery code; `false` when it is not one of the account's.
    pub fn use_recovery_code(
        &mut self,
        account: AccountId,
        code: &str,
    ) -> Result<bool, StoreError> {
        let changed = self.connection.execute(
            "DELETE FROM account_recovery_codes WHERE account_id = ?1 AND code_hash = ?2",
            params![account.0, secret_hash(code)],
        )?;
        Ok(changed == 1)
    }

    /// Recovery codes left.
    pub fn recovery_codes_left(&self, account: AccountId) -> Result<i64, StoreError> {
        Ok(self.connection.query_row(
            "SELECT count(*) FROM account_recovery_codes WHERE account_id = ?1",
            [account.0],
            |row| row.get(0),
        )?)
    }

    /// Turns two-step sign-in off (the user, or the owner's reset): the normal password works
    /// in mail apps again. Returns whether it was on.
    pub fn disable_two_step(&mut self, account: AccountId) -> Result<bool, StoreError> {
        let transaction = self.immediate()?;
        let removed = transaction.execute(
            "DELETE FROM account_two_step WHERE account_id = ?1 AND enabled = 1",
            [account.0],
        )?;
        transaction.execute(
            "DELETE FROM account_two_step WHERE account_id = ?1",
            [account.0],
        )?;
        transaction.execute(
            "DELETE FROM account_recovery_codes WHERE account_id = ?1",
            [account.0],
        )?;
        transaction.commit()?;
        Ok(removed == 1)
    }

    /// Whether the account at `address` signs in with two steps (mail apps then need an app
    /// password).
    pub fn two_step_enabled(&self, address: &Address) -> Result<bool, StoreError> {
        Ok(self.connection.query_row(
            "SELECT count(*) FROM account_two_step t JOIN accounts a ON a.id = t.account_id
             WHERE a.address = ?1 AND t.enabled = 1",
            [address.as_str()],
            |row| row.get::<_, i64>(0),
        )? == 1)
    }

    /// Whether the owner requires two-step sign-in for the account (D-264).
    pub fn two_step_required(&self, account: AccountId) -> Result<bool, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT two_step_required FROM accounts WHERE id = ?1",
                [account.0],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?
            == 1)
    }

    /// The owner requires (or stops requiring) two-step sign-in for the mailbox at `address`.
    pub fn set_two_step_required(
        &mut self,
        address: &Address,
        required: bool,
    ) -> Result<(), StoreError> {
        let changed = self.connection.execute(
            "UPDATE accounts SET two_step_required = ?2 WHERE address = ?1",
            params![address.as_str(), i64::from(required)],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Keeps an app password (its hash) for the account; returns its id.
    pub fn create_app_password(
        &mut self,
        account: AccountId,
        (name, password): (&str, &str),
        now: i64,
    ) -> Result<i64, StoreError> {
        self.connection.execute(
            "INSERT INTO app_passwords (account_id, name, password_hash, created) VALUES (?1, ?2, ?3, ?4)",
            params![account.0, name, secret_hash(password), now],
        )?;
        Ok(self.connection.last_insert_rowid())
    }

    /// The account's app passwords, newest first.
    pub fn app_passwords(&self, account: AccountId) -> Result<Vec<AppPassword>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT id, name, created, last_used FROM app_passwords WHERE account_id = ?1 ORDER BY id DESC",
        )?;
        let rows = statement.query_map([account.0], |row| {
            Ok(AppPassword {
                id: row.get(0)?,
                name: row.get(1)?,
                created: row.get(2)?,
                last_used: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Removes one of the account's app passwords.
    pub fn delete_app_password(&mut self, account: AccountId, id: i64) -> Result<(), StoreError> {
        let removed = self.connection.execute(
            "DELETE FROM app_passwords WHERE id = ?1 AND account_id = ?2",
            params![id, account.0],
        )?;
        if removed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// The account at `address` whose app password `password` is, noting its use.
    pub fn app_password_account(
        &mut self,
        address: &Address,
        password: &str,
        now: i64,
    ) -> Result<Option<AccountId>, StoreError> {
        let found: Option<(i64, i64)> = self
            .connection
            .query_row(
                "SELECT p.id, p.account_id FROM app_passwords p JOIN accounts a ON a.id = p.account_id
                 WHERE a.address = ?1 AND p.password_hash = ?2 AND a.status = 'active'",
                params![address.as_str(), secret_hash(password)],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((id, account)) = found else {
            return Ok(None);
        };
        self.connection.execute(
            "UPDATE app_passwords SET last_used = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        Ok(Some(AccountId(account)))
    }
}

fn replace_codes(
    transaction: &rusqlite::Transaction<'_>,
    account: AccountId,
    code_hashes: &[String],
) -> Result<(), StoreError> {
    transaction.execute(
        "DELETE FROM account_recovery_codes WHERE account_id = ?1",
        [account.0],
    )?;
    for hash in code_hashes {
        transaction.execute(
            "INSERT OR IGNORE INTO account_recovery_codes (account_id, code_hash) VALUES (?1, ?2)",
            params![account.0, hash],
        )?;
    }
    Ok(())
}
