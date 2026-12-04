//! Dashboard sign-in (7.3): password, then a second factor, then a session cookie; password
//! confirmations and full re-authentication for sensitive work. The rules are the old
//! dashboard's (`backend/auth.py`). Everything here is blocking: run it on the blocking pool.
//!
//! Argon2id never runs while the store is held: the password is checked between two short
//! store visits, and the second visit refuses if the sign-in record changed meanwhile.

mod email;
mod security;

use std::sync::{Arc, Mutex, MutexGuard};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use mailadmin_auth::PasswordHasher;
use mailadmin_core::{Secret, hex};
use mailadmin_store::{
    Admin, Answer, BudgetLimits, Challenge, ChallengePurpose, Event, Factor, Reservation, Session,
    Store, StoreError,
};

use crate::{KeyError, SecretKeys, TotpSecret};

pub use email::EmailStatus;
pub use security::Setup;

/// How long a challenge waits for its second factor.
const CHALLENGE_SECONDS: i64 = 300;
/// A password confirmation and a full re-authentication each last this long.
pub const GRANT_SECONDS: i64 = 300;
/// The longest a session lives, and the cookie's `Max-Age`.
pub const SESSION_SECONDS: i64 = 43_200;
/// A session unused this long has ended.
const IDLE_SECONDS: i64 = 900;
const TOKEN_BYTES: usize = 32;

/// Password and factor attempts: 30 in 15 minutes, 15 of them from one client.
const AUTH_BUDGET: BudgetLimits = BudgetLimits {
    total: 30,
    per_peer: 15,
    window: 900,
};

const CHALLENGE_PURPOSE: &str = "challenge";
const SESSION_PURPOSE: &str = "session";
const CSRF_PURPOSE: &str = "csrf";
const TOTP_PURPOSE: &str = "totp";
const RECOVERY_PURPOSE: &str = "recovery";

/// Why sign-in work was refused. Each maps to one code the UI knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    /// Wrong password, factor or challenge.
    #[error("authentication failed")]
    Failed,
    /// No valid session.
    #[error("authentication required")]
    Required,
    /// The work needs a full re-authentication from the last five minutes.
    #[error("recent authentication required")]
    RecentRequired,
    /// The work needs a password confirmation from the last five minutes.
    #[error("password confirmation required")]
    ConfirmationRequired,
    /// Too many attempts; try again after this many seconds.
    #[error("rate limited")]
    RateLimited(i64),
    /// Sign-in is closed until the owner recovers it (after an offline restore).
    #[error("authentication unavailable")]
    Unavailable,
    /// The TOTP replacement offer is gone or belongs to another session.
    #[error("replacement expired")]
    ReplacementExpired,
    /// Emailed codes are not available.
    #[error("email code unavailable")]
    EmailUnavailable,
    /// A code was sent less than a minute ago; wait this many seconds.
    #[error("email code resend limited")]
    ResendLimited(i64),
    /// Emailed codes cannot be turned on before a delivery is confirmed.
    #[error("email delivery not confirmed")]
    DeliveryUnconfirmed,
    /// The new password does not meet the rule.
    #[error("invalid master password")]
    InvalidPassword,
    /// Setup has completed already.
    #[error("setup closed")]
    SetupClosed,
    /// The setup token is wrong or expired, or setup was not started.
    #[error("setup denied")]
    SetupDenied,
    /// A failure the client cannot fix (database, keys, random source).
    #[error("internal error")]
    Internal,
}

impl From<StoreError> for AuthError {
    fn from(_: StoreError) -> Self {
        Self::Internal
    }
}

impl From<KeyError> for AuthError {
    fn from(_: KeyError) -> Self {
        Self::Internal
    }
}

/// A password sign-in attempt.
#[derive(Debug, Clone)]
pub struct Credentials {
    /// The owner's address, which the UI sends with the password.
    pub email: String,
    /// The dashboard password.
    pub password: Secret<String>,
    /// The client address, for the rate budget.
    pub peer: String,
}

/// The second factors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactorKind {
    /// A code from the authenticator.
    Totp,
    /// A code sent by email.
    Email,
    /// A single-use recovery code.
    Recovery,
}

/// A challenge answered with a second factor.
#[derive(Debug, Clone)]
pub struct FactorAttempt {
    /// The challenge token from the password step.
    pub challenge: Secret<String>,
    /// Which factor.
    pub kind: FactorKind,
    /// The code.
    pub code: Secret<String>,
    /// The client address, for the rate budget.
    pub peer: String,
}

/// What a request needs from its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Any valid session.
    Session,
    /// A password confirmation or full re-authentication from the last five minutes.
    Confirmed,
    /// A full re-authentication from the last five minutes.
    Recent,
}

/// The owner's sign-in.
#[derive(Debug, Clone)]
pub struct Authenticator {
    store: Arc<Mutex<Store>>,
    keys: Arc<SecretKeys>,
    hasher: Arc<PasswordHasher>,
    owner: String,
    /// Where emailed codes come from; `None` offers no emailed codes.
    code_sender: Option<String>,
}

impl Authenticator {
    /// Sign-in for the owner `owner` (the address the UI signs in with).
    #[must_use]
    pub fn new(
        store: Arc<Mutex<Store>>,
        keys: Arc<SecretKeys>,
        hasher: Arc<PasswordHasher>,
        owner: &str,
    ) -> Self {
        Self {
            store,
            keys,
            hasher,
            owner: owner.to_owned(),
            code_sender: None,
        }
    }

    /// The owner's address.
    #[must_use]
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// The password step of sign-in: a challenge for the second factor.
    pub fn login(&self, credentials: &Credentials, now: i64) -> Result<Secret<String>, AuthError> {
        let admin = self.verified_password(credentials, now)?;
        self.issue(ChallengePurpose::Login, None, admin.revision, now)
    }

    /// The password step of re-authentication inside `session`.
    pub fn reauth(
        &self,
        credentials: &Credentials,
        session: &Secret<String>,
        now: i64,
    ) -> Result<Secret<String>, AuthError> {
        let admin = self.verified_password(credentials, now)?;
        let current = self.session(session, Need::Session, now)?;
        self.issue(ChallengePurpose::Reauth, Some(current), admin.revision, now)
    }

    /// A five-minute password confirmation for `session`.
    pub fn confirm(
        &self,
        credentials: &Credentials,
        session: &Secret<String>,
        now: i64,
    ) -> Result<(), AuthError> {
        let admin = self.verified_password(credentials, now)?;
        let current = self.session(session, Need::Session, now)?;
        self.issue(
            ChallengePurpose::Confirmation,
            Some(current),
            admin.revision,
            now,
        )
        .map(drop)
    }

    /// The second factor of sign-in: a new session token for the cookie.
    pub fn verify_login(
        &self,
        attempt: &FactorAttempt,
        now: i64,
    ) -> Result<Secret<String>, AuthError> {
        let token = random_token()?;
        let digest = self.keys.digest(token.expose(), SESSION_PURPOSE);
        self.answer(
            attempt,
            (ChallengePurpose::Login, None),
            (Some(digest), now),
        )?;
        Ok(token)
    }

    /// The second factor of re-authentication: `session` becomes recent.
    pub fn verify_reauth(
        &self,
        attempt: &FactorAttempt,
        session: &Secret<String>,
        now: i64,
    ) -> Result<(), AuthError> {
        let current = self.session(session, Need::Session, now)?;
        self.answer(
            attempt,
            (ChallengePurpose::Reauth, Some(current)),
            (None, now),
        )
    }

    /// Checks `token` against what the request needs and records the activity. Returns the
    /// session's digest.
    pub fn session(
        &self,
        token: &Secret<String>,
        need: Need,
        now: i64,
    ) -> Result<String, AuthError> {
        let digest = self.keys.digest(token.expose(), SESSION_PURPOSE);
        let mut store = self.lock()?;
        let admin = usable(&store)?;
        let session = store.session(&digest)?.ok_or(AuthError::Required)?;
        let live = session.revision == admin.revision
            && session.expires > now
            && session.last_activity.saturating_add(IDLE_SECONDS) > now;
        if !live {
            return Err(AuthError::Required);
        }
        let recent = session
            .recent_auth
            .is_some_and(|at| at.saturating_add(GRANT_SECONDS) > now);
        let granted = match need {
            Need::Session => Ok(()),
            Need::Recent if recent => Ok(()),
            Need::Recent => Err(AuthError::RecentRequired),
            Need::Confirmed if recent || store.confirmed(&digest, admin.revision, now)? => Ok(()),
            Need::Confirmed => Err(AuthError::ConfirmationRequired),
        };
        granted?;
        store.touch_session(&digest, now)?;
        Ok(digest)
    }

    /// The CSRF token of a session (D-155): derived from the cookie, so nothing is stored.
    #[must_use]
    pub fn csrf_token(&self, session: &Secret<String>) -> String {
        self.keys.digest(session.expose(), CSRF_PURPOSE)
    }

    /// Whether `offered` is the CSRF token of `session`, compared in constant time.
    #[must_use]
    pub fn csrf_matches(&self, session: &Secret<String>, offered: &str) -> bool {
        self.keys.matches(session.expose(), offered, CSRF_PURPOSE)
    }

    /// Ends the session of `token`, if any.
    pub fn logout(&self, token: &Secret<String>, now: i64) -> Result<(), AuthError> {
        let digest = self.keys.digest(token.expose(), SESSION_PURPOSE);
        self.lock()?.end_session(&digest, now)?;
        Ok(())
    }

    /// Reserves one attempt from the sign-in budget of `peer`.
    fn reserve(&self, peer: &str, now: i64) -> Result<(), AuthError> {
        let reservation = Reservation {
            bucket: "auth",
            peer,
            limits: AUTH_BUDGET,
            now,
        };
        match self.lock()?.reserve(&reservation)? {
            Some(seconds) => Err(AuthError::RateLimited(seconds)),
            None => Ok(()),
        }
    }

    /// Checks the owner's password; returns the sign-in record it was checked against.
    fn verified_password(&self, credentials: &Credentials, now: i64) -> Result<Admin, AuthError> {
        self.reserve(&credentials.peer, now)?;
        if mailadmin_auth::check_master_password(&credentials.password).is_err() {
            self.count_failure(now);
            return Err(AuthError::InvalidPassword);
        }
        let before = self.admin()?;
        let stored = before.password_hash.expose();
        let known = before.initialized && credentials.email == self.owner;
        // A wrong address still costs a full hash, so it cannot be told apart by timing.
        let matched = self
            .hasher
            .verify(&credentials.password, known.then_some(stored.as_str()))
            .map_err(|_| AuthError::Internal)?;
        let after = self.admin()?;
        if matched && known && after.revision == before.revision {
            Ok(after)
        } else {
            self.count_failure(now);
            Err(AuthError::Failed)
        }
    }

    /// Counts a failed sign-in for the monitors (7.9); a store failure only costs the count.
    fn count_failure(&self, now: i64) {
        let noted = self
            .lock()
            .and_then(|mut store| Ok(store.note_event(Event::SignInFailure, now)?));
        if noted.is_err() {
            tracing::warn!(component = "auth", "a failed sign-in was not counted");
        }
    }

    fn issue(
        &self,
        purpose: ChallengePurpose,
        session: Option<String>,
        revision: i64,
        now: i64,
    ) -> Result<Secret<String>, AuthError> {
        let token = random_token()?;
        let lifetime = match purpose {
            ChallengePurpose::Confirmation => GRANT_SECONDS,
            ChallengePurpose::Login | ChallengePurpose::Reauth => CHALLENGE_SECONDS,
        };
        let expires = now.saturating_add(lifetime);
        self.lock()?.add_challenge(&Challenge {
            digest: self.keys.digest(token.expose(), CHALLENGE_PURPOSE),
            purpose,
            session,
            revision,
            created: now,
            expires,
        })?;
        Ok(token)
    }

    /// A challenge of `purpose` (owned by `session` for re-authentication) still valid now.
    fn valid_challenge(
        &self,
        token: &Secret<String>,
        (purpose, session): (ChallengePurpose, Option<&str>),
        now: i64,
    ) -> Result<Challenge, AuthError> {
        let digest = self.keys.digest(token.expose(), CHALLENGE_PURPOSE);
        let store = self.lock()?;
        let admin = usable(&store)?;
        let challenge = store.challenge(&digest)?.ok_or(AuthError::Failed)?;
        let valid = challenge.purpose == purpose
            && challenge.expires > now
            && challenge.revision == admin.revision
            && challenge.session.as_deref() == session;
        if valid {
            Ok(challenge)
        } else {
            Err(AuthError::Failed)
        }
    }

    fn answer(
        &self,
        attempt: &FactorAttempt,
        (purpose, session): (ChallengePurpose, Option<String>),
        (new_session, now): (Option<String>, i64),
    ) -> Result<(), AuthError> {
        self.reserve(&attempt.peer, now)?;
        let challenge =
            self.valid_challenge(&attempt.challenge, (purpose, session.as_deref()), now)?;
        let factor = self.factor(attempt, now)?;
        let new_session = new_session.map(|digest| Session {
            digest,
            revision: challenge.revision,
            created: now,
            last_activity: now,
            expires: now.saturating_add(SESSION_SECONDS),
            recent_auth: None,
        });
        let answer = Answer {
            challenge: &challenge,
            factor: &factor,
            new_session: new_session.as_ref(),
            now,
        };
        if self.lock()?.answer_challenge(&answer)? {
            Ok(())
        } else {
            self.count_failure(now);
            Err(AuthError::Failed)
        }
    }

    /// The factor as the store checks it; a TOTP code that matches no step is a step that is
    /// never accepted, so the attempt is still audited as rejected.
    fn factor(&self, attempt: &FactorAttempt, now: i64) -> Result<Factor, AuthError> {
        let code = attempt.code.expose();
        match attempt.kind {
            FactorKind::Email => self.email_factor(attempt),
            FactorKind::Recovery => Ok(Factor::Recovery(self.keys.digest(code, RECOVERY_PURPOSE))),
            FactorKind::Totp => {
                let step = self.totp_secret()?.matching_step(code, now);
                Ok(Factor::TotpStep(step.unwrap_or(i64::MIN)))
            }
        }
    }

    fn totp_secret(&self) -> Result<TotpSecret, AuthError> {
        let sealed = self.admin()?.totp_secret;
        if sealed.expose().is_empty() {
            return Err(AuthError::Failed);
        }
        let bytes = self.keys.open(sealed.expose(), TOTP_PURPOSE)?;
        Ok(TotpSecret::from_bytes(bytes))
    }

    /// The sign-in record, unless sign-in is closed.
    fn admin(&self) -> Result<Admin, AuthError> {
        let store = self.lock()?;
        usable(&store)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Store>, AuthError> {
        self.store.lock().map_err(|_| AuthError::Internal)
    }
}

/// The sign-in record, unless an offline restore closed sign-in.
fn usable(store: &Store) -> Result<Admin, AuthError> {
    let admin = store.admin()?;
    if admin.recovery_required {
        Err(AuthError::Unavailable)
    } else {
        Ok(admin)
    }
}

pub(crate) fn random_token() -> Result<Secret<String>, AuthError> {
    let mut bytes = [0_u8; TOKEN_BYTES];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| AuthError::Internal)?;
    Ok(Secret::new(hex(&bytes)))
}
