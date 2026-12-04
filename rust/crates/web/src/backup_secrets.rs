//! The backup password and R2 key as the database keeps them (R9 10.1): sealed together, so
//! `serve` and the dashboard's backup form read and write the same thing.

use mailadmin_core::Secret;
use serde::{Deserialize, Serialize};

use crate::{KeyError, SecretKeys};

const PURPOSE: &str = "backup-settings";

/// The backup password and the R2 key.
#[derive(Debug)]
pub struct BackupSecrets {
    /// Derives the backup keys.
    pub password: Secret<String>,
    /// The R2 access key id.
    pub key_id: Secret<String>,
    /// The R2 secret access key.
    pub secret: Secret<String>,
}

/// Plain only inside the sealed bytes.
#[derive(Serialize, Deserialize)]
struct Plain {
    password: String,
    key_id: String,
    secret: String,
}

/// Why the secrets could not be sealed or opened.
#[derive(Debug, thiserror::Error)]
pub enum BackupSecretsError {
    /// The keys failed (or the sealed text was altered).
    #[error(transparent)]
    Keys(#[from] KeyError),
    /// The opened text is not what was sealed.
    #[error("the sealed backup settings are unreadable")]
    Format,
}

/// `secrets` sealed for the database.
pub fn seal_backup_secrets(
    keys: &SecretKeys,
    secrets: &BackupSecrets,
) -> Result<String, BackupSecretsError> {
    let plain = Plain {
        password: secrets.password.expose().clone(),
        key_id: secrets.key_id.expose().clone(),
        secret: secrets.secret.expose().clone(),
    };
    let bytes = serde_json::to_vec(&plain).map_err(|_| BackupSecretsError::Format)?;
    Ok(keys.seal(&bytes, PURPOSE)?)
}

/// The secrets `sealed` holds.
pub fn open_backup_secrets(
    keys: &SecretKeys,
    sealed: &str,
) -> Result<BackupSecrets, BackupSecretsError> {
    let bytes = keys.open(sealed, PURPOSE)?;
    let plain: Plain = serde_json::from_slice(&bytes).map_err(|_| BackupSecretsError::Format)?;
    Ok(BackupSecrets {
        password: Secret::new(plain.password),
        key_id: Secret::new(plain.key_id),
        secret: Secret::new(plain.secret),
    })
}
