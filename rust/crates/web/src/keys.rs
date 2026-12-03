//! The two keys that protect sign-in data at rest: one seals secrets the server must read back
//! (AES-256-GCM), one makes keyed digests of values it only compares (HMAC-SHA256).
//!
//! They live in `<data directory>/keys`, never in the database, so a copy of the database alone
//! reveals neither.

use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use aws_lc_rs::aead::{AES_256_GCM, Aad, NONCE_LEN, Nonce, RandomizedNonceKey};
use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::hmac;
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use mailadmin_core::hex;

const FILE_NAME: &str = "keys";
const KEY_BYTES: usize = 32;
const PRIVATE_FILE: u32 = 0o600;

/// Why a key operation failed.
#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    /// The key file could not be read or written.
    #[error("key file error: {0}")]
    Io(#[from] std::io::Error),
    /// The key file is a link or other special file, or others than its owner may use it.
    #[error("the key file must be a regular file only its owner can access (0600)")]
    Exposed,
    /// The key file is not two 32-byte keys.
    #[error("the key file is damaged")]
    Damaged,
    /// A sealed value was altered, belongs to another purpose or was sealed with other keys.
    #[error("a stored secret cannot be opened")]
    Unreadable,
    /// The crypto provider failed.
    #[error("cryptographic operation failed")]
    Crypto,
}

/// The loaded keys.
pub struct SecretKeys {
    sealing: RandomizedNonceKey,
    digest: hmac::Key,
}

impl std::fmt::Debug for SecretKeys {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SecretKeys(***)")
    }
}

impl SecretKeys {
    /// Reads the keys that exist; never creates them.
    pub fn load(data_directory: &Path) -> Result<Self, KeyError> {
        let bytes = read_private(&data_directory.join(FILE_NAME))?;
        let (sealing, digest) = bytes
            .split_at_checked(KEY_BYTES)
            .filter(|(_, rest)| rest.len() == KEY_BYTES)
            .ok_or(KeyError::Damaged)?;
        Ok(Self {
            sealing: RandomizedNonceKey::new(&AES_256_GCM, sealing)
                .map_err(|_| KeyError::Crypto)?,
            digest: hmac::Key::new(hmac::HMAC_SHA256, digest),
        })
    }

    /// Reads the keys, creating them first if there are none. Only for a dashboard that is not
    /// set up yet: new keys cannot open anything sealed before.
    pub fn load_or_create(data_directory: &Path) -> Result<Self, KeyError> {
        if !data_directory.join(FILE_NAME).try_exists()? {
            create(data_directory)?;
        }
        Self::load(data_directory)
    }

    /// Encrypts a value for one purpose; the result is text for the database.
    pub fn seal(&self, value: &[u8], purpose: &str) -> Result<String, KeyError> {
        let mut data = value.to_vec();
        let nonce = self
            .sealing
            .seal_in_place_append_tag(Aad::from(purpose.as_bytes()), &mut data)
            .map_err(|_| KeyError::Crypto)?;
        Ok(format!("{}{}", hex(nonce.as_ref()), hex(&data)))
    }

    /// Reverses `seal` for the same purpose.
    pub fn open(&self, sealed: &str, purpose: &str) -> Result<Vec<u8>, KeyError> {
        let mut data = from_hex(sealed).ok_or(KeyError::Unreadable)?;
        if data.len() < NONCE_LEN {
            return Err(KeyError::Unreadable);
        }
        let mut ciphertext = data.split_off(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(&data).map_err(|_| KeyError::Unreadable)?;
        self.sealing
            .open_in_place(nonce, Aad::from(purpose.as_bytes()), &mut ciphertext)
            .map(|plain| plain.to_vec())
            .map_err(|_| KeyError::Unreadable)
    }

    /// Encrypts bytes for one purpose: the nonce, then the ciphertext and tag (deleted-mailbox
    /// archives, D-191, which would double in size as text).
    pub fn seal_bytes(&self, value: &[u8], purpose: &str) -> Result<Vec<u8>, KeyError> {
        let mut data = value.to_vec();
        let nonce = self
            .sealing
            .seal_in_place_append_tag(Aad::from(purpose.as_bytes()), &mut data)
            .map_err(|_| KeyError::Crypto)?;
        let mut sealed = nonce.as_ref().to_vec();
        sealed.append(&mut data);
        Ok(sealed)
    }

    /// Reverses `seal_bytes` for the same purpose.
    pub fn open_bytes(&self, sealed: &[u8], purpose: &str) -> Result<Vec<u8>, KeyError> {
        let (nonce, ciphertext) = sealed
            .split_at_checked(NONCE_LEN)
            .ok_or(KeyError::Unreadable)?;
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| KeyError::Unreadable)?;
        let mut ciphertext = ciphertext.to_vec();
        self.sealing
            .open_in_place(nonce, Aad::from(purpose.as_bytes()), &mut ciphertext)
            .map(|plain| plain.to_vec())
            .map_err(|_| KeyError::Unreadable)
    }

    /// A keyed digest of `value` that differs for every purpose.
    #[must_use]
    pub fn digest(&self, value: &str, purpose: &str) -> String {
        let message = format!("{purpose}\0{value}");
        hex(hmac::sign(&self.digest, message.as_bytes()).as_ref())
    }

    /// Whether `value` is what `expected` is the digest of, compared in constant time.
    #[must_use]
    pub fn matches(&self, value: &str, expected: &str, purpose: &str) -> bool {
        let found = self.digest(value, purpose);
        verify_slices_are_equal(found.as_bytes(), expected.as_bytes()).is_ok()
    }
}

fn read_private(path: &Path) -> Result<Vec<u8>, KeyError> {
    // Not `metadata`: a link to a private file elsewhere is not accepted either.
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(KeyError::Exposed);
    }
    Ok(fs::read(path)?)
}

/// Writes new keys so that the file is either absent or complete.
fn create(data_directory: &Path) -> Result<(), KeyError> {
    let mut bytes = [0_u8; KEY_BYTES * 2];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| KeyError::Crypto)?;
    let staged = data_directory.join("keys.new");
    // Left over from an interrupted creation: it was never used.
    if staged.try_exists()? {
        fs::remove_file(&staged)?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_FILE)
        .open(&staged)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    fs::rename(&staged, data_directory.join(FILE_NAME))?;
    File::open(data_directory)?.sync_all()?;
    Ok(())
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|start| u8::from_str_radix(text.get(start..start + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> (tempfile::TempDir, SecretKeys) {
        let directory = tempfile::tempdir().expect("temporary directory");
        let keys = SecretKeys::load_or_create(directory.path()).expect("keys");
        (directory, keys)
    }

    #[test]
    fn a_sealed_value_opens_only_for_its_purpose() {
        let (_directory, keys) = keys();
        let sealed = keys.seal(b"secret", "totp").expect("seal");
        assert_eq!(keys.open(&sealed, "totp").expect("open"), b"secret");
        assert_ne!(sealed, keys.seal(b"secret", "totp").expect("seal again"));
        assert!(matches!(
            keys.open(&sealed, "enrollment"),
            Err(KeyError::Unreadable)
        ));
    }

    #[test]
    fn sealed_bytes_open_only_for_their_purpose_and_unaltered() {
        let (_directory, keys) = keys();
        let sealed = keys
            .seal_bytes(b"archive", "deleted-mailbox:1")
            .expect("seal");
        assert_eq!(
            keys.open_bytes(&sealed, "deleted-mailbox:1").expect("open"),
            b"archive"
        );
        assert!(keys.open_bytes(&sealed, "deleted-mailbox:2").is_err());
        let mut altered = sealed.clone();
        if let Some(last) = altered.last_mut() {
            *last ^= 1;
        }
        assert!(keys.open_bytes(&altered, "deleted-mailbox:1").is_err());
        assert!(keys.open_bytes(&sealed[..5], "deleted-mailbox:1").is_err());
    }

    #[test]
    fn altered_or_foreign_sealed_text_is_refused() {
        let (_directory, keys) = keys();
        let (_other_directory, other) = self::keys();
        let sealed = keys.seal(b"secret", "totp").expect("seal");
        let mut altered = sealed.clone();
        let last = altered.pop().expect("digit");
        altered.push(if last == '0' { '1' } else { '0' });
        for text in [altered.as_str(), "", "zz", "abc", "00", "é0"] {
            assert!(keys.open(text, "totp").is_err(), "{text:?}");
        }
        assert!(other.open(&sealed, "totp").is_err());
    }

    #[test]
    fn keys_are_kept_private_and_reused() {
        let (directory, keys) = keys();
        let path = directory.path().join("keys");
        let mode = fs::metadata(&path).expect("metadata").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let again = SecretKeys::load_or_create(directory.path()).expect("reload");
        let digest = keys.digest("token", "bootstrap");
        assert!(again.matches("token", &digest, "bootstrap"));
        assert!(!again.matches("token", &digest, "recovery"));
        assert!(!again.matches("other", &digest, "bootstrap"));
    }

    #[test]
    fn a_key_file_others_can_use_or_a_link_to_one_is_refused() {
        let (directory, _) = keys();
        let path = directory.path().join("keys");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).expect("expose");
        assert!(matches!(
            SecretKeys::load(directory.path()),
            Err(KeyError::Exposed)
        ));

        let (elsewhere, _) = self::keys();
        let (linked, _) = self::keys();
        let link = linked.path().join("keys");
        fs::remove_file(&link).expect("remove");
        std::os::unix::fs::symlink(elsewhere.path().join("keys"), &link).expect("link");
        assert!(matches!(
            SecretKeys::load_or_create(linked.path()),
            Err(KeyError::Exposed)
        ));
    }

    #[test]
    fn a_damaged_or_missing_key_file_is_not_replaced() {
        let (directory, _) = keys();
        let path = directory.path().join("keys");
        fs::write(&path, [0_u8; 10]).expect("damage");
        for _ in 0..2 {
            assert!(matches!(
                SecretKeys::load_or_create(directory.path()),
                Err(KeyError::Damaged)
            ));
        }
        fs::remove_file(&path).expect("remove");
        assert!(matches!(
            SecretKeys::load(directory.path()),
            Err(KeyError::Io(_))
        ));
    }
}
