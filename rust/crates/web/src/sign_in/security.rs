//! Changes to the sign-in itself: first-run setup, a new password, new recovery codes and a new
//! TOTP secret. Each change after setup ends every session, so the UI signs in again.

use mailadmin_core::Secret;
use mailadmin_store::{Expiring, RecentSession, TotpReplacement};

use super::{AuthError, Authenticator, GRANT_SECONDS, Need, RECOVERY_PURPOSE, TOTP_PURPOSE};
use crate::enrollment::{RECOVERY_BYTES, RECOVERY_CODES, random_hex};
use crate::{Confirmation, Enrollment, SetupError, TotpOffer, TotpSecret, hash_master_password};

/// How long an offered replacement secret waits for its first code.
const REPLACEMENT_SECONDS: i64 = 600;
const REPLACEMENT_PURPOSE: &str = "replacement";

/// The setup request: a token alone starts it, a token with password and code finishes it.
#[derive(Debug, Clone)]
pub struct Setup {
    /// The setup token from `mailadmin bootstrap`.
    pub token: Secret<String>,
    /// The client address, for the rate budget.
    pub peer: String,
}

impl Authenticator {
    /// Starts setup: the TOTP secret to add to an authenticator.
    pub fn begin_setup(&self, setup: &Setup, now: i64) -> Result<TotpOffer, AuthError> {
        self.reserve(&setup.peer, now)?;
        let secret = {
            let mut store = self.lock()?;
            Enrollment::new(&mut store, &self.keys)
                .begin(&setup.token, now)
                .map_err(setup_error)?
        };
        self.offer(&secret)
    }

    /// Finishes setup: returns the recovery codes, shown once.
    pub fn finish_setup(
        &self,
        setup: &Setup,
        (password, code): (&Secret<String>, &Secret<String>),
        now: i64,
    ) -> Result<Vec<Secret<String>>, AuthError> {
        self.reserve(&setup.peer, now)?;
        // The token first: nobody without it makes the server hash.
        {
            let mut store = self.lock()?;
            Enrollment::new(&mut store, &self.keys)
                .check(&setup.token, now)
                .map_err(setup_error)?;
        }
        let password_hash = self.new_password_hash(password)?;
        let request = Confirmation {
            token: setup.token.clone(),
            password_hash,
            code: code.clone(),
        };
        let mut store = self.lock()?;
        Enrollment::new(&mut store, &self.keys)
            .confirm(&request, now)
            .map_err(setup_error)
    }

    /// Sets a new password; every session ends.
    pub fn change_password(
        &self,
        session: &Secret<String>,
        password: &Secret<String>,
        now: i64,
    ) -> Result<(), AuthError> {
        let digest = self.session(session, Need::Recent, now)?;
        let hash = self.new_password_hash(password)?;
        // Checked again in the change's transaction: the session may have ended meanwhile.
        let changed =
            self.lock()?
                .change_admin_password(hash.expose(), &recent(&digest, now), now)?;
        if changed {
            Ok(())
        } else {
            Err(AuthError::RecentRequired)
        }
    }

    /// Replaces the recovery codes; every session ends. Returns the new codes, shown once.
    pub fn renew_recovery_codes(
        &self,
        session: &Secret<String>,
        now: i64,
    ) -> Result<Vec<Secret<String>>, AuthError> {
        let digest = self.session(session, Need::Recent, now)?;
        let (codes, verifiers) = self.recovery_codes()?;
        let renewed = self
            .lock()?
            .renew_recovery_codes(&verifiers, &recent(&digest, now), now)?;
        if renewed {
            Ok(codes)
        } else {
            Err(AuthError::RecentRequired)
        }
    }

    /// Offers a new TOTP secret to this session.
    pub fn begin_totp(&self, session: &Secret<String>, now: i64) -> Result<TotpOffer, AuthError> {
        let digest = self.session(session, Need::Recent, now)?;
        let secret = TotpSecret::generate().ok_or(AuthError::Internal)?;
        let offer = Expiring {
            value: Secret::new(self.keys.seal(secret.bytes(), REPLACEMENT_PURPOSE)?),
            expires: now.saturating_add(REPLACEMENT_SECONDS),
        };
        self.lock()?.offer_totp(&offer, &digest)?;
        self.offer(&secret)
    }

    /// Puts the offered secret in place once a code proves it; every session ends. Returns new
    /// recovery codes, shown once.
    pub fn confirm_totp(
        &self,
        session: &Secret<String>,
        (code, peer): (&Secret<String>, &str),
        now: i64,
    ) -> Result<Vec<Secret<String>>, AuthError> {
        self.reserve(peer, now)?;
        let digest = self.session(session, Need::Recent, now)?;
        let (secret, offered) = self.offered_secret(&digest, now)?;
        let step = secret
            .matching_step(code.expose(), now)
            .ok_or(AuthError::Failed)?;
        let (codes, recovery_verifiers) = self.recovery_codes()?;
        let replacement = TotpReplacement {
            sealed_secret: self.keys.seal(secret.bytes(), TOTP_PURPOSE)?,
            offered,
            step,
            recent_since: now.saturating_sub(GRANT_SECONDS),
            session: digest,
            recovery_verifiers,
            now,
        };
        if self.lock()?.replace_totp(&replacement)? {
            Ok(codes)
        } else {
            // A newer offer, an ended session or a step not newer than the last one used.
            Err(AuthError::Failed)
        }
    }

    /// The secret on offer to `session`, and its sealed form as stored.
    fn offered_secret(&self, session: &str, now: i64) -> Result<(TotpSecret, String), AuthError> {
        let offered = self.lock()?.offered_totp()?;
        let (secret, _) = offered
            .filter(|(secret, owner)| secret.expires > now && owner == session)
            .ok_or(AuthError::ReplacementExpired)?;
        let sealed = secret.value.expose().clone();
        let bytes = self.keys.open(&sealed, REPLACEMENT_PURPOSE)?;
        Ok((TotpSecret::from_bytes(bytes), sealed))
    }

    fn offer(&self, secret: &TotpSecret) -> Result<TotpOffer, AuthError> {
        TotpOffer::new(secret, &self.owner).ok_or(AuthError::Internal)
    }

    fn new_password_hash(&self, password: &Secret<String>) -> Result<Secret<String>, AuthError> {
        hash_master_password(&self.hasher, password).map_err(|error| match error {
            mailadmin_auth::PasswordError::Unacceptable => AuthError::InvalidPassword,
            _ => AuthError::Internal,
        })
    }

    /// New recovery codes and their digests.
    fn recovery_codes(&self) -> Result<(Vec<Secret<String>>, Vec<String>), AuthError> {
        let codes = (0..RECOVERY_CODES)
            .map(|_| {
                random_hex(RECOVERY_BYTES)
                    .map(Secret::new)
                    .map_err(setup_error)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let verifiers = codes
            .iter()
            .map(|code| self.keys.digest(code.expose(), RECOVERY_PURPOSE))
            .collect();
        Ok((codes, verifiers))
    }
}

/// The session a security change comes from, as the store checks it.
fn recent(digest: &str, now: i64) -> RecentSession<'_> {
    RecentSession {
        digest,
        since: now.saturating_sub(GRANT_SECONDS),
    }
}

fn setup_error(error: SetupError) -> AuthError {
    match error {
        SetupError::Closed => AuthError::SetupClosed,
        SetupError::Denied => AuthError::SetupDenied,
        SetupError::WrongCode => AuthError::Failed,
        SetupError::Password(mailadmin_auth::PasswordError::Unacceptable) => {
            AuthError::InvalidPassword
        }
        SetupError::Password(_)
        | SetupError::Store(_)
        | SetupError::Keys(_)
        | SetupError::Random => AuthError::Internal,
    }
}
