//! The backup keys: derived from the backup password with Argon2id and a salt kept in the
//! bucket's plain `config` object. One key seals objects (AES-256-GCM, the object id as
//! associated data); another makes object ids (HMAC-SHA256 of the content), so equal content
//! is stored once and an id reveals nothing to someone without the password.

use aws_lc_rs::aead::{AES_256_GCM, Aad, NONCE_LEN, Nonce, RandomizedNonceKey};
use aws_lc_rs::hmac;
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use mailadmin_core::{Secret, from_hex, hex};
use serde::{Deserialize, Serialize};

/// Argon2id cost: 64 MiB, 3 passes, one lane (the password hashing's, D-155).
const MEMORY_KIB: u32 = 64 * 1024;
const PASSES: u32 = 3;
const LANES: u32 = 1;
const SALT_BYTES: usize = 16;
const KEY_BYTES: usize = 32;
/// Sealed in `config` so a wrong password is told apart from damage.
const CHECK: &[u8] = b"mailadmin-backup";
const FORMAT: u32 = 1;

/// Why backup work failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BackupError {
    /// The password does not open this bucket's backups.
    #[error("wrong backup password")]
    WrongPassword,
    /// An object or manifest was altered, or is not ours.
    #[error("backup data is damaged")]
    Damaged,
    /// The crypto provider or random source failed.
    #[error("cryptographic operation failed")]
    Crypto,
    /// The storage failed.
    #[error("storage: {0}")]
    Storage(String),
    /// The local data could not be read or written.
    #[error("local files: {0}")]
    Local(String),
    /// The bucket would grow past its cap.
    #[error("backup would exceed the bucket cap")]
    OverBudget,
}

/// The bucket's plain `config` object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaultConfig {
    /// The format version.
    pub format: u32,
    /// Argon2id memory in KiB.
    pub memory_kib: u32,
    /// Argon2id passes.
    pub passes: u32,
    /// Argon2id lanes.
    pub lanes: u32,
    /// The salt, hex.
    pub salt: String,
    /// `CHECK` sealed with the derived key, hex.
    pub check: String,
}

/// The derived keys.
pub struct Vault {
    sealing: RandomizedNonceKey,
    naming: hmac::Key,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Vault")
    }
}

impl Vault {
    /// New keys for a new bucket: a fresh salt and its `config`.
    pub fn create(password: &Secret<String>) -> Result<(Self, VaultConfig), BackupError> {
        let mut salt = [0_u8; SALT_BYTES];
        SystemRandom::new()
            .fill(&mut salt)
            .map_err(|_| BackupError::Crypto)?;
        let mut config = VaultConfig {
            format: FORMAT,
            memory_kib: MEMORY_KIB,
            passes: PASSES,
            lanes: LANES,
            salt: hex(&salt),
            check: String::new(),
        };
        let vault = Self::derive(password, &config)?;
        config.check = hex(&vault.seal(CHECK, "config")?);
        Ok((vault, config))
    }

    /// The keys of an existing bucket; refuses a wrong password.
    pub fn open(password: &Secret<String>, config: &VaultConfig) -> Result<Self, BackupError> {
        // The costs come from a plain object anyone with bucket access could change: only ours
        // are taken, so a forged one cannot make the server hash for hours or run out of memory.
        let ours = (
            config.format,
            config.memory_kib,
            config.passes,
            config.lanes,
        ) == (FORMAT, MEMORY_KIB, PASSES, LANES);
        if !ours || config.salt.len() != SALT_BYTES * 2 {
            return Err(BackupError::Damaged);
        }
        let vault = Self::derive(password, config)?;
        let check = from_hex(&config.check).ok_or(BackupError::Damaged)?;
        match vault.open_sealed(&check, "config") {
            Ok(plain) if plain == CHECK => Ok(vault),
            _ => Err(BackupError::WrongPassword),
        }
    }

    fn derive(password: &Secret<String>, config: &VaultConfig) -> Result<Self, BackupError> {
        let salt = from_hex(&config.salt).ok_or(BackupError::Damaged)?;
        let params = argon2::Params::new(
            config.memory_kib,
            config.passes,
            config.lanes,
            Some(KEY_BYTES * 2),
        )
        .map_err(|_| BackupError::Damaged)?;
        let argon =
            argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
        let mut keys = [0_u8; KEY_BYTES * 2];
        argon
            .hash_password_into(password.expose().as_bytes(), &salt, &mut keys)
            .map_err(|_| BackupError::Crypto)?;
        let (sealing, naming) = keys.split_at(KEY_BYTES);
        Ok(Self {
            sealing: RandomizedNonceKey::new(&AES_256_GCM, sealing)
                .map_err(|_| BackupError::Crypto)?,
            naming: hmac::Key::new(hmac::HMAC_SHA256, naming),
        })
    }

    /// The id of content: a keyed digest, hex.
    #[must_use]
    pub fn object_id(&self, content: &[u8]) -> String {
        hex(hmac::sign(&self.naming, content).as_ref())
    }

    /// Nonce, then ciphertext and tag; `context` (the object id or manifest name) is bound in.
    pub fn seal(&self, plain: &[u8], context: &str) -> Result<Vec<u8>, BackupError> {
        let mut data = plain.to_vec();
        let nonce = self
            .sealing
            .seal_in_place_append_tag(Aad::from(context.as_bytes()), &mut data)
            .map_err(|_| BackupError::Crypto)?;
        let mut sealed = nonce.as_ref().to_vec();
        sealed.append(&mut data);
        Ok(sealed)
    }

    /// Reverses `seal` for the same context.
    pub fn open_sealed(&self, sealed: &[u8], context: &str) -> Result<Vec<u8>, BackupError> {
        let (nonce, ciphertext) = sealed
            .split_at_checked(NONCE_LEN)
            .ok_or(BackupError::Damaged)?;
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| BackupError::Damaged)?;
        let mut data = ciphertext.to_vec();
        self.sealing
            .open_in_place(nonce, Aad::from(context.as_bytes()), &mut data)
            .map(|plain| plain.to_vec())
            .map_err(|_| BackupError::Damaged)
    }

    /// Opens an object and checks that its content has the id it is stored under.
    pub fn open_object(&self, sealed: &[u8], id: &str) -> Result<Vec<u8>, BackupError> {
        let plain = self.open_sealed(sealed, id)?;
        if self.object_id(&plain) == id {
            Ok(plain)
        } else {
            Err(BackupError::Damaged)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn password(text: &str) -> Secret<String> {
        Secret::new(text.to_owned())
    }

    #[test]
    fn the_same_password_opens_and_another_is_refused() {
        let (vault, config) = Vault::create(&password("correct horse")).expect("create");
        let reopened = Vault::open(&password("correct horse"), &config).expect("open");
        let id = vault.object_id(b"message");
        assert_eq!(id, reopened.object_id(b"message"));
        let sealed = vault.seal(b"message", &id).expect("seal");
        assert_eq!(
            reopened.open_object(&sealed, &id).expect("open"),
            b"message"
        );
        assert!(matches!(
            Vault::open(&password("wrong"), &config),
            Err(BackupError::WrongPassword)
        ));
    }

    #[test]
    fn an_object_under_another_id_or_altered_is_damaged() {
        let (vault, _) = Vault::create(&password("p")).expect("create");
        let (id, other) = (vault.object_id(b"one"), vault.object_id(b"two"));
        let sealed = vault.seal(b"one", &id).expect("seal");
        assert_eq!(
            vault.open_object(&sealed, &other),
            Err(BackupError::Damaged)
        );
        let mut altered = sealed.clone();
        if let Some(byte) = altered.get_mut(20) {
            *byte ^= 1;
        }
        assert_eq!(vault.open_object(&altered, &id), Err(BackupError::Damaged));
        // Sealed under the right context but with content of another id.
        let swapped = vault.seal(b"two", &id).expect("seal");
        assert_eq!(vault.open_object(&swapped, &id), Err(BackupError::Damaged));
    }

    #[test]
    fn a_config_of_another_format_or_cost_is_refused_before_hashing() {
        let (_, config) = Vault::create(&password("p")).expect("create");
        let mut changed = vec![config.clone(); 5];
        changed[0].format = 2;
        changed[1].passes = 2_000_000_000;
        changed[2].memory_kib = 4 * 1024 * 1024;
        changed[3].lanes = 64;
        changed[4].salt = "00".to_owned();
        for forged in changed {
            assert!(matches!(
                Vault::open(&password("p"), &forged),
                Err(BackupError::Damaged)
            ));
        }
    }
}
