//! The dashboard owner's sign-in record and the first-run setup writes.
//!
//! Secrets arrive here already hashed or sealed; the store never sees a plain one.

use mailadmin_core::Secret;
use rusqlite::{Connection, TransactionBehavior, params};

use crate::files::random_name;
use crate::{Store, StoreError};

/// A stored value that stops being valid at `expires` (Unix time).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expiring {
    /// Hashed or sealed value.
    pub value: Secret<String>,
    /// First moment it is no longer valid.
    pub expires: i64,
}

/// The sign-in record. There is exactly one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Admin {
    /// Whether setup has completed; once true it never reopens.
    pub initialized: bool,
    /// Argon2id hash; empty before setup.
    pub password_hash: Secret<String>,
    /// Sealed TOTP secret; empty before setup.
    pub totp_secret: Secret<String>,
    /// Time step of the last accepted TOTP code, which may not be used again.
    pub last_step: i64,
    /// Raised by every password or factor change; older sessions and challenges are void.
    pub revision: i64,
    /// Set by an offline restore: sign-in is refused until the owner recovers it.
    pub recovery_required: bool,
    /// Digest of the setup token.
    pub bootstrap: Option<Expiring>,
    /// Sealed TOTP secret offered during setup.
    pub enrollment: Option<Expiring>,
}

/// Everything setup records when it completes.
#[derive(Debug, Clone)]
pub struct Initialization {
    /// Digest of the setup token used; setup is refused if it is no longer the current one.
    pub bootstrap_digest: Secret<String>,
    /// Argon2id hash of the chosen password.
    pub password_hash: Secret<String>,
    /// Sealed TOTP secret.
    pub totp_secret: Secret<String>,
    /// Time step of the code that proved the secret.
    pub totp_step: i64,
    /// Digests of the single-use recovery codes.
    pub recovery_verifiers: Secret<Vec<String>>,
    /// Unix time.
    pub now: i64,
}

impl Store {
    /// The sign-in record.
    pub fn admin(&self) -> Result<Admin, StoreError> {
        let admin = self.connection.query_row(
            "SELECT initialized, password_hash, totp_secret, last_step, bootstrap_hash,
                    bootstrap_expiry, enrollment_secret, enrollment_expiry, revision,
                    recovery_required
             FROM admin_auth WHERE id = 1",
            [],
            |row| {
                Ok(Admin {
                    initialized: row.get(0)?,
                    password_hash: Secret::new(row.get(1)?),
                    totp_secret: Secret::new(row.get(2)?),
                    last_step: row.get(3)?,
                    bootstrap: expiring(row.get(4)?, row.get(5)?),
                    enrollment: expiring(row.get(6)?, row.get(7)?),
                    revision: row.get(8)?,
                    recovery_required: row.get(9)?,
                })
            },
        )?;
        Ok(admin)
    }

    /// Replaces the setup token and drops any setup in progress.
    pub fn set_bootstrap(&mut self, token: &Expiring) -> Result<(), StoreError> {
        self.update_open_setup(
            "UPDATE admin_auth SET bootstrap_hash = ?1, bootstrap_expiry = ?2,
             enrollment_secret = NULL, enrollment_expiry = 0 WHERE id = 1 AND initialized = 0",
            token,
        )
    }

    /// Records the TOTP secret offered during setup.
    pub fn set_enrollment(&mut self, secret: &Expiring) -> Result<(), StoreError> {
        self.update_open_setup(
            "UPDATE admin_auth SET enrollment_secret = ?1, enrollment_expiry = ?2
             WHERE id = 1 AND initialized = 0",
            secret,
        )
    }

    fn update_open_setup(&mut self, statement: &str, value: &Expiring) -> Result<(), StoreError> {
        let changed = self
            .connection
            .execute(statement, params![value.value.expose(), value.expires])?;
        if changed == 0 {
            Err(StoreError::SetupClosed)
        } else {
            Ok(())
        }
    }

    /// Completes setup in one transaction and closes it for good.
    pub fn initialize_admin(&mut self, setup: &Initialization) -> Result<(), StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = transaction.execute(
            "UPDATE admin_auth SET initialized = 1, password_hash = ?1, totp_secret = ?2,
             last_step = ?3, revision = revision + 1, bootstrap_hash = NULL,
             bootstrap_expiry = 0, enrollment_secret = NULL, enrollment_expiry = 0
             WHERE id = 1 AND initialized = 0 AND bootstrap_hash = ?4",
            params![
                setup.password_hash.expose(),
                setup.totp_secret.expose(),
                setup.totp_step,
                setup.bootstrap_digest.expose()
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::SetupClosed);
        }
        replace_recovery_codes(&transaction, setup.recovery_verifiers.expose())?;
        audit(&transaction, setup.now, ("setup", "initialized"))?;
        transaction.commit()?;
        Ok(())
    }

    /// Digests of the recovery codes not yet used.
    pub fn unused_recovery_codes(&self) -> Result<Vec<String>, StoreError> {
        let mut statement = self
            .connection
            .prepare("SELECT verifier FROM recovery_codes WHERE consumed = 0")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

fn expiring(value: Option<String>, expires: i64) -> Option<Expiring> {
    value.map(|value| Expiring {
        value: Secret::new(value),
        expires,
    })
}

pub(crate) fn replace_recovery_codes(
    connection: &Connection,
    verifiers: &[String],
) -> Result<(), StoreError> {
    connection.execute("DELETE FROM recovery_codes", [])?;
    for verifier in verifiers {
        connection.execute(
            "INSERT INTO recovery_codes (verifier) VALUES (?1)",
            [verifier],
        )?;
    }
    Ok(())
}

/// One audit line: what was done and how it ended.
pub(crate) fn audit(
    connection: &Connection,
    now: i64,
    (action, outcome): (&str, &str),
) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO audit_logs (created, action, outcome, request_id) VALUES (?1, ?2, ?3, ?4)",
        params![now, action, outcome, random_name()?],
    )?;
    Ok(())
}
