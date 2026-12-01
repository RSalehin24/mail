//! Argon2id password hashing (D-155: m=64 MiB, t=3, p=1, one hash at a time).

use std::sync::{Mutex, MutexGuard, PoisonError};

use argon2::{
    ARGON2ID_IDENT, Algorithm, Argon2, Params, PasswordHash, PasswordHasher as _,
    PasswordVerifier as _, Version, password_hash::Error as HashError,
};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use mailadmin_core::Secret;

const MEMORY_KIB: u32 = 64 * 1024;
const PASSES: u32 = 3;
const LANES: u32 = 1;
const SALT_BYTES: usize = 16;
const MASTER_MIN_CHARS: usize = 16;
const MASTER_MAX_BYTES: usize = 1024;

/// Verified against when there is no stored hash, so an unknown account costs the same time as
/// a wrong password. It matches no password.
const NOBODY: &str = "$argon2id$v=19$m=65536,t=3,p=1$bm8tc3VjaC1hY2NvdW50$\
                      AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// Why a password could not be hashed or checked.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum PasswordError {
    /// The new password does not meet the length rules.
    #[error("password must be at least 16 characters and at most 1024 bytes")]
    Unacceptable,
    /// The stored hash cannot be read.
    #[error("stored password hash is invalid")]
    InvalidHash,
    /// Hashing failed (random source or memory).
    #[error("password hashing failed")]
    Failed,
}

/// The rule for the dashboard's password.
pub fn check_master_password(password: &Secret<String>) -> Result<(), PasswordError> {
    let password = password.expose();
    if password.chars().count() < MASTER_MIN_CHARS || password.len() > MASTER_MAX_BYTES {
        Err(PasswordError::Unacceptable)
    } else {
        Ok(())
    }
}

/// Hashes and verifies passwords. Share one instance: it lets only one hash run at a time, so
/// hashing never takes more than 64 MiB of the service's memory.
#[derive(Debug, Default)]
pub struct PasswordHasher {
    one_at_a_time: Mutex<()>,
}

impl PasswordHasher {
    /// A hasher with the production parameters.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A new hash with a random salt, in the PHC string format.
    pub fn hash(&self, password: &Secret<String>) -> Result<String, PasswordError> {
        let mut salt = [0_u8; SALT_BYTES];
        SystemRandom::new()
            .fill(&mut salt)
            .map_err(|_| PasswordError::Failed)?;
        let argon2 = argon2()?;
        let _turn = self.turn();
        argon2
            .hash_password_with_salt(password.expose().as_bytes(), &salt)
            .map(|hash| hash.to_string())
            .map_err(|_| PasswordError::Failed)
    }

    /// Whether `password` matches `stored`. With no stored hash the answer is `false` after the
    /// same work.
    pub fn verify(
        &self,
        password: &Secret<String>,
        stored: Option<&str>,
    ) -> Result<bool, PasswordError> {
        let hash = stored.unwrap_or(NOBODY);
        if !within_bounds(hash) {
            return Err(PasswordError::InvalidHash);
        }
        let argon2 = argon2()?;
        let _turn = self.turn();
        let outcome = argon2.verify_password(password.expose().as_bytes(), hash);
        match outcome {
            Ok(()) => Ok(stored.is_some()),
            Err(HashError::PasswordInvalid) => Ok(false),
            Err(_) => Err(PasswordError::InvalidHash),
        }
    }

    fn turn(&self) -> MutexGuard<'_, ()> {
        // The lock guards no data, so a panic while it was held spoils nothing.
        self.one_at_a_time
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// Verification obeys what the stored text asks for, so anything but Argon2id with at most our
/// memory and passes is refused: a damaged database must not break the memory bound.
fn within_bounds(stored: &str) -> bool {
    let Ok(hash) = PasswordHash::new(stored) else {
        return false;
    };
    let Ok(params) = Params::try_from(&hash) else {
        return false;
    };
    hash.algorithm == ARGON2ID_IDENT
        && hash.version == Some(Version::V0x13.into())
        && params.m_cost() <= MEMORY_KIB
        && params.t_cost() <= PASSES
        && params.p_cost() == LANES
}

fn argon2() -> Result<Argon2<'static>, PasswordError> {
    let params = Params::new(MEMORY_KIB, PASSES, LANES, None).map_err(|_| PasswordError::Failed)?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(text: &str) -> Secret<String> {
        Secret::new(text.to_owned())
    }

    /// From the Argon2 reference implementation's test suite (`src/test.c`).
    const REFERENCE: &str = "$argon2id$v=19$m=65536,t=2,p=1$c29tZXNhbHQ$\
                             CTFhFdXPJO1aFaMaO6Mm5c8y7cJHAph8ArZWb2GRPPc";

    #[test]
    fn the_reference_vector_verifies() {
        let hasher = PasswordHasher::new();
        assert_eq!(
            hasher.verify(&secret("password"), Some(REFERENCE)),
            Ok(true)
        );
        assert_eq!(
            hasher.verify(&secret("Password"), Some(REFERENCE)),
            Ok(false)
        );
    }

    #[test]
    fn a_new_hash_uses_the_decided_parameters_and_a_fresh_salt() {
        let hasher = PasswordHasher::new();
        let password = secret("correct horse battery staple");
        let first = hasher.hash(&password).expect("hash");
        let second = hasher.hash(&password).expect("hash");
        assert!(
            first.starts_with("$argon2id$v=19$m=65536,t=3,p=1$"),
            "{first}"
        );
        assert_ne!(first, second);
        assert!(!first.contains("horse"));
        assert_eq!(hasher.verify(&password, Some(&first)), Ok(true));
        assert_eq!(
            hasher.verify(&secret("wrong password value"), Some(&first)),
            Ok(false)
        );
    }

    #[test]
    fn a_missing_account_never_verifies() {
        let hasher = PasswordHasher::new();
        for password in ["", "password", "no-such-account"] {
            assert_eq!(hasher.verify(&secret(password), None), Ok(false));
        }
    }

    #[test]
    fn an_unreadable_hash_is_an_error_not_a_mismatch() {
        let hasher = PasswordHasher::new();
        for stored in ["", "plaintext", "$argon2id$v=19$m=65536,t=3,p=1$"] {
            assert_eq!(
                hasher.verify(&secret("password"), Some(stored)),
                Err(PasswordError::InvalidHash),
                "{stored:?}"
            );
        }
    }

    #[test]
    fn a_stored_hash_cannot_ask_for_another_algorithm_or_more_work() {
        let hasher = PasswordHasher::new();
        for (from, to) in [
            ("argon2id", "argon2i"),
            ("argon2id", "argon2d"),
            ("v=19", "v=16"),
            ("m=65536", "m=262144"),
            ("t=2", "t=4"),
            ("p=1", "p=2"),
        ] {
            let stored = REFERENCE.replace(from, to);
            assert_eq!(
                hasher.verify(&secret("password"), Some(&stored)),
                Err(PasswordError::InvalidHash),
                "{stored}"
            );
        }
    }

    #[test]
    fn the_master_password_length_rules() {
        assert_eq!(check_master_password(&secret(&"a".repeat(16))), Ok(()));
        assert_eq!(check_master_password(&secret(&"é".repeat(16))), Ok(()));
        assert_eq!(check_master_password(&secret(&"a".repeat(1024))), Ok(()));
        for refused in ["a".repeat(15), "é".repeat(8), "a".repeat(1025)] {
            assert_eq!(
                check_master_password(&secret(&refused)),
                Err(PasswordError::Unacceptable)
            );
        }
    }
}
