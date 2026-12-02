//! First-run setup: the operator issues a token on the server, the owner proves it, scans a
//! TOTP secret, chooses a password and gets single-use recovery codes. Setup never reopens.
//!
//! Rate limiting belongs to the HTTP route (7.3).

use std::path::Path;

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use mailadmin_auth::{PasswordError, PasswordHasher, check_master_password};
use mailadmin_core::{Secret, hex};
use mailadmin_store::{Admin, Expiring, Initialization, Store, StoreError};

use crate::{KeyError, SecretKeys, TotpSecret};

const TOKEN_SECONDS: i64 = 30 * 60;
const SECRET_SECONDS: i64 = 5 * 60;
const TOKEN_BYTES: usize = 32;
pub(crate) const RECOVERY_CODES: usize = 5;
pub(crate) const RECOVERY_BYTES: usize = 16;

const TOKEN_PURPOSE: &str = "bootstrap";
const ENROLLMENT_PURPOSE: &str = "enrollment";
const TOTP_PURPOSE: &str = "totp";
const RECOVERY_PURPOSE: &str = "recovery";

/// Why a setup step was refused.
#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    /// The dashboard is already set up.
    #[error("setup is closed")]
    Closed,
    /// The token is wrong or expired, or setup was not started.
    #[error("setup denied")]
    Denied,
    /// The authenticator code does not match.
    #[error("authentication failed")]
    WrongCode,
    /// The chosen password was refused or could not be hashed.
    #[error(transparent)]
    Password(#[from] PasswordError),
    /// The database failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The sealing keys failed.
    #[error(transparent)]
    Keys(#[from] KeyError),
    /// The system random source failed.
    #[error("random source unavailable")]
    Random,
}

/// What the owner sends to finish setup, with the chosen password already hashed (outside the
/// store lock, by `hash_master_password`).
#[derive(Debug, Clone)]
pub struct Confirmation {
    /// The setup token.
    pub token: Secret<String>,
    /// Argon2id hash of the new dashboard password.
    pub password_hash: Secret<String>,
    /// A current code from the authenticator.
    pub code: Secret<String>,
}

/// Checks the dashboard password rule and hashes the password. Slow (Argon2id): never call it
/// while the store is held.
pub fn hash_master_password(
    hasher: &PasswordHasher,
    password: &Secret<String>,
) -> Result<Secret<String>, PasswordError> {
    check_master_password(password)?;
    hasher.hash(password).map(Secret::new)
}

/// Issues a new setup token (replacing any earlier one), creating the sealing keys if needed.
/// Only the digest is kept, so the returned token cannot be shown again.
pub fn issue_setup_token(
    store: &mut Store,
    data_directory: &Path,
    now: i64,
) -> Result<Secret<String>, SetupError> {
    // Checked first: a set-up dashboard must never get new keys in place of lost ones.
    if store.admin()?.initialized {
        return Err(SetupError::Closed);
    }
    let keys = SecretKeys::load_or_create(data_directory)?;
    let token = random_hex(TOKEN_BYTES)?;
    store.set_bootstrap(&Expiring {
        value: Secret::new(keys.digest(&token, TOKEN_PURPOSE)),
        expires: now.saturating_add(TOKEN_SECONDS),
    })?;
    Ok(Secret::new(token))
}

/// The two setup steps a holder of the token goes through.
#[derive(Debug)]
pub struct Enrollment<'a> {
    store: &'a mut Store,
    keys: &'a SecretKeys,
}

impl<'a> Enrollment<'a> {
    /// Setup against this store and these keys.
    pub fn new(store: &'a mut Store, keys: &'a SecretKeys) -> Self {
        Self { store, keys }
    }

    /// The TOTP secret to add to an authenticator; the same one until it expires.
    pub fn begin(&mut self, token: &Secret<String>, now: i64) -> Result<TotpSecret, SetupError> {
        let admin = self.admitted(token, now)?;
        if let Some(offered) = admin.enrollment.filter(|offered| offered.expires > now) {
            return self.offered(&offered);
        }
        let secret = TotpSecret::generate().ok_or(SetupError::Random)?;
        self.store.set_enrollment(&Expiring {
            value: Secret::new(self.keys.seal(secret.bytes(), ENROLLMENT_PURPOSE)?),
            expires: now.saturating_add(SECRET_SECONDS),
        })?;
        Ok(secret)
    }

    /// Whether `token` currently opens setup; checked before the slow password hash.
    pub fn check(&self, token: &Secret<String>, now: i64) -> Result<(), SetupError> {
        self.admitted(token, now).map(drop)
    }

    /// Completes setup and returns the recovery codes, which are never shown again.
    pub fn confirm(
        &mut self,
        request: &Confirmation,
        now: i64,
    ) -> Result<Vec<Secret<String>>, SetupError> {
        let admin = self.admitted(&request.token, now)?;
        let offered = admin
            .enrollment
            .filter(|offered| offered.expires > now)
            .ok_or(SetupError::Denied)?;
        let secret = self.offered(&offered)?;
        let step = secret
            .matching_step(request.code.expose(), now)
            .ok_or(SetupError::WrongCode)?;
        let codes = (0..RECOVERY_CODES)
            .map(|_| random_hex(RECOVERY_BYTES))
            .collect::<Result<Vec<_>, _>>()?;
        self.store.initialize_admin(&Initialization {
            bootstrap_digest: Secret::new(self.keys.digest(request.token.expose(), TOKEN_PURPOSE)),
            password_hash: request.password_hash.clone(),
            totp_secret: Secret::new(self.keys.seal(secret.bytes(), TOTP_PURPOSE)?),
            totp_step: step,
            recovery_verifiers: Secret::new(
                codes
                    .iter()
                    .map(|code| self.keys.digest(code, RECOVERY_PURPOSE))
                    .collect(),
            ),
            now,
        })?;
        Ok(codes.into_iter().map(Secret::new).collect())
    }

    /// The sign-in record, if `token` currently opens setup.
    fn admitted(&self, token: &Secret<String>, now: i64) -> Result<Admin, SetupError> {
        let admin = self.store.admin()?;
        let valid = !admin.initialized
            && admin.bootstrap.as_ref().is_some_and(|current| {
                current.expires > now
                    && self
                        .keys
                        .matches(token.expose(), current.value.expose(), TOKEN_PURPOSE)
            });
        if valid {
            Ok(admin)
        } else {
            Err(SetupError::Denied)
        }
    }

    fn offered(&self, offered: &Expiring) -> Result<TotpSecret, SetupError> {
        let bytes = self.keys.open(offered.value.expose(), ENROLLMENT_PURPOSE)?;
        Ok(TotpSecret::from_bytes(bytes))
    }
}

pub(crate) fn random_hex(length: usize) -> Result<String, SetupError> {
    let mut bytes = vec![0_u8; length];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| SetupError::Random)?;
    Ok(hex(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_764_000_000;
    const PASSWORD: &str = "a long dashboard password";

    fn password() -> Secret<String> {
        Secret::new(PASSWORD.to_owned())
    }

    struct Setup {
        directory: tempfile::TempDir,
        store: Store,
        keys: SecretKeys,
        token: Secret<String>,
    }

    fn setup() -> Setup {
        let directory = tempfile::tempdir().expect("temporary directory");
        let mut store = Store::open(directory.path()).expect("open");
        let token = issue_setup_token(&mut store, directory.path(), NOW).expect("token");
        let keys = SecretKeys::load(directory.path()).expect("keys");
        Setup {
            directory,
            store,
            keys,
            token,
        }
    }

    impl Setup {
        fn begin(&mut self, now: i64) -> Result<TotpSecret, SetupError> {
            Enrollment::new(&mut self.store, &self.keys).begin(&self.token, now)
        }

        fn confirm(&mut self, request: &Confirmation, now: i64) -> Result<usize, SetupError> {
            Enrollment::new(&mut self.store, &self.keys)
                .confirm(request, now)
                .map(|codes| codes.len())
        }

        fn request(&self, secret: &TotpSecret, now: i64) -> Confirmation {
            Confirmation {
                token: self.token.clone(),
                password_hash: hash_master_password(&PasswordHasher::new(), &password())
                    .expect("hash"),
                code: Secret::new(secret.code(now / 30).expect("code")),
            }
        }
    }

    #[test]
    fn setup_records_hashed_and_sealed_values_only_and_closes() {
        let mut setup = setup();
        let secret = setup.begin(NOW).expect("begin");
        let request = setup.request(&secret, NOW);
        let codes = Enrollment::new(&mut setup.store, &setup.keys)
            .confirm(&request, NOW)
            .expect("confirm");

        let admin = setup.store.admin().expect("record");
        assert!(admin.initialized && admin.bootstrap.is_none() && admin.enrollment.is_none());
        assert_eq!(admin.last_step, NOW / 30);
        assert_eq!(
            PasswordHasher::new().verify(&password(), Some(admin.password_hash.expose())),
            Ok(true)
        );
        let sealed = setup
            .keys
            .open(admin.totp_secret.expose(), "totp")
            .expect("open");
        assert_eq!(sealed, secret.bytes());
        let stored = setup.store.unused_recovery_codes().expect("codes");
        assert_eq!((codes.len(), stored.len()), (5, 5));
        for code in &codes {
            assert_eq!(code.expose().len(), 32);
            assert!(stored.contains(&setup.keys.digest(code.expose(), "recovery")));
            assert!(!stored.contains(code.expose()));
        }

        assert!(matches!(setup.begin(NOW), Err(SetupError::Denied)));
        let reissued = issue_setup_token(&mut setup.store, setup.directory.path(), NOW);
        assert!(matches!(reissued, Err(SetupError::Closed)));
    }

    #[test]
    fn debug_output_holds_no_code_hash_or_sealed_secret() {
        let mut setup = setup();
        let secret = setup.begin(NOW).expect("begin");
        let request = setup.request(&secret, NOW);
        let shown = format!("{request:?} {:?}", setup.store.admin().expect("record"));
        let admin = setup.store.admin().expect("record");
        for hidden in [
            request.code.expose(),
            request.password_hash.expose(),
            request.token.expose(),
            admin.bootstrap.expect("token").value.expose(),
            admin.enrollment.expect("secret").value.expose(),
        ] {
            assert!(!shown.contains(hidden.as_str()), "{shown}");
        }
    }

    #[test]
    fn a_wrong_expired_or_replaced_token_is_denied() {
        let mut setup = setup();
        assert!(matches!(
            setup.begin(NOW + TOKEN_SECONDS),
            Err(SetupError::Denied)
        ));
        let first = setup.token.clone();
        setup.token = Secret::new("0".repeat(64));
        assert!(matches!(setup.begin(NOW), Err(SetupError::Denied)));
        issue_setup_token(&mut setup.store, setup.directory.path(), NOW).expect("second");
        setup.token = first;
        assert!(matches!(setup.begin(NOW), Err(SetupError::Denied)));
    }

    #[test]
    fn the_offered_secret_is_kept_until_it_expires() {
        let mut setup = setup();
        let first = setup.begin(NOW).expect("first");
        assert_eq!(setup.begin(NOW + 1).expect("again"), first);
        assert_ne!(setup.begin(NOW + SECRET_SECONDS).expect("renewed"), first);
    }

    #[test]
    fn a_refused_confirmation_leaves_setup_open() {
        let mut setup = setup();
        let early = setup.request(&TotpSecret::from_bytes(vec![1; 20]), NOW);
        assert!(matches!(
            setup.confirm(&early, NOW),
            Err(SetupError::Denied)
        ));

        let secret = setup.begin(NOW).expect("begin");
        let weak = hash_master_password(&PasswordHasher::new(), &Secret::new("short".into()));
        assert_eq!(weak.map(|_| ()), Err(PasswordError::Unacceptable));
        let mut wrong = setup.request(&secret, NOW);
        wrong.code = Secret::new(secret.code(NOW / 30 + 5).expect("code"));
        assert!(matches!(
            setup.confirm(&wrong, NOW),
            Err(SetupError::WrongCode)
        ));
        let late = NOW + SECRET_SECONDS;
        let expired = setup.request(&secret, late);
        assert!(matches!(
            setup.confirm(&expired, late),
            Err(SetupError::Denied)
        ));

        assert!(!setup.store.admin().expect("record").initialized);
        let good = setup.request(&secret, NOW);
        assert_eq!(setup.confirm(&good, NOW).expect("confirm"), 5);
    }
}
