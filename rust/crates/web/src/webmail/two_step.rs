//! Mailbox users' two-step sign-in (R9 10.5, D-261): an authenticator code after the password
//! at the webmail's sign-in; one-time recovery codes for a lost authenticator (the owner can
//! also reset it from the dashboard); app passwords, which mail apps use instead of the normal
//! password while two-step sign-in is on; and the details mail apps connect with.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};

use mailadmin_core::{Address, Secret};
use mailadmin_store::{AccountId, secret_hash};
use serde_json::{Value, json};

use super::{Webmail, WebmailError};
use crate::enrollment::random_hex;
use crate::sign_in::random_token;
use crate::{TotpOffer, TotpSecret};

const SECRET_PURPOSE: &str = "webmail-totp";
const CHALLENGE_PURPOSE: &str = "webmail-challenge";
/// A sign-in waits this long for its code.
const CHALLENGE_SECONDS: i64 = 5 * 60;
/// Wrong codes one sign-in may try before it must start again (the password throttle then
/// slows a guesser down).
const CHALLENGE_ATTEMPTS: u32 = 5;
const RECOVERY_CODES: usize = 8;
/// Recovery codes: 8 random bytes as `xxxx-xxxx-xxxx-xxxx`.
const RECOVERY_BYTES: usize = 8;
/// App passwords: 10 random bytes as `xxxxx-xxxxx-xxxxx-xxxxx`.
const APP_PASSWORD_BYTES: usize = 10;
const MAX_APP_PASSWORDS: usize = 20;
const MAX_APP_NAME: usize = 64;
const IMAP_PORT: u16 = 993;
const SUBMISSION_PORT: u16 = 587;

/// Sign-ins waiting for their second step, by challenge digest.
#[derive(Debug, Default, Clone)]
pub(super) struct Challenges(Arc<Mutex<HashMap<String, Waiting>>>);

#[derive(Debug, Clone, Copy)]
struct Waiting {
    account: AccountId,
    expires: i64,
    attempts: u32,
    purpose: Purpose,
}

/// What a waiting sign-in still needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// The authenticator's code.
    Code,
    /// Setting two-step sign-in up, because the owner requires it (D-264).
    Setup,
}

impl Challenges {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Waiting>> {
        // A plain map stays consistent if a holder panicked.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What a sign-in leads to.
#[derive(Debug)]
pub enum Login {
    /// Signed in: the session token (for the cookie) and its CSRF token.
    Session(Secret<String>, String),
    /// Two-step sign-in is on: this challenge goes back with the code.
    Code(Secret<String>),
    /// The owner requires two-step sign-in and it is not set up: this challenge sets it up.
    Setup(Secret<String>),
}

impl Webmail {
    /// The first step: the password. Leads to a session, or to a challenge for the code.
    pub async fn sign_in(
        &self,
        (address, password): (&str, Secret<String>),
        peer: IpAddr,
        now: i64,
    ) -> Result<Login, WebmailError> {
        let address = Address::parse(address.trim()).ok();
        let account = self.check_password((address, password), peer).await?;
        let (enabled, required) = {
            let store = self.lock()?;
            let enabled = store.two_step(account)?.is_some_and(|state| state.enabled);
            (enabled, store.two_step_required(account)?)
        };
        match (enabled, required) {
            (true, _) => Ok(Login::Code(self.challenge(account, Purpose::Code, now)?)),
            (false, true) => Ok(Login::Setup(self.challenge(
                account,
                Purpose::Setup,
                now,
            )?)),
            (false, false) => {
                let (token, csrf) = self.open_session(account, now)?;
                Ok(Login::Session(token, csrf))
            }
        }
    }

    fn challenge(
        &self,
        account: AccountId,
        purpose: Purpose,
        now: i64,
    ) -> Result<Secret<String>, WebmailError> {
        let challenge = random_token().map_err(|_| WebmailError::Internal)?;
        let mut waiting = self.challenges.lock();
        waiting.retain(|_, entry| entry.expires > now);
        let entry = Waiting {
            account,
            expires: now + CHALLENGE_SECONDS,
            attempts: 0,
            purpose,
        };
        waiting.insert(
            self.keys.digest(challenge.expose(), CHALLENGE_PURPOSE),
            entry,
        );
        Ok(challenge)
    }

    /// The account of a waiting sign-in for `purpose`, counting one more try; a sign-in past
    /// its time or its tries is gone.
    fn attempt(
        &self,
        challenge: &Secret<String>,
        purpose: Purpose,
        now: i64,
    ) -> Result<(String, AccountId), WebmailError> {
        let key = self.keys.digest(challenge.expose(), CHALLENGE_PURPOSE);
        let mut waiting = self.challenges.lock();
        let entry = waiting
            .get_mut(&key)
            .filter(|entry| entry.expires > now && entry.purpose == purpose)
            .ok_or(WebmailError::NoSession)?;
        entry.attempts += 1;
        let account = entry.account;
        if entry.attempts > CHALLENGE_ATTEMPTS {
            waiting.remove(&key);
            return Err(WebmailError::NoSession);
        }
        Ok((key, account))
    }

    /// A required setup at sign-in (D-264), step one: a new secret to add to an authenticator.
    pub fn setup_offer(
        &self,
        challenge: &Secret<String>,
        now: i64,
    ) -> Result<TotpOffer, WebmailError> {
        let (_, account) = self.attempt(challenge, Purpose::Setup, now)?;
        let address = self.address(account)?;
        let secret = TotpSecret::generate().ok_or(WebmailError::Internal)?;
        let sealed = self
            .keys
            .seal(secret.bytes(), SECRET_PURPOSE)
            .map_err(|_| WebmailError::Internal)?;
        self.lock()?.offer_two_step(account, &sealed, now)?;
        TotpOffer::for_issuer(&secret, &address, &self.hostname).ok_or(WebmailError::Internal)
    }

    /// Step two: the first code turns it on; returns the recovery codes and a session.
    pub fn setup_enable(
        &self,
        (challenge, code): (&Secret<String>, &str),
        now: i64,
    ) -> Result<(Vec<String>, Secret<String>, String), WebmailError> {
        let (key, account) = self.attempt(challenge, Purpose::Setup, now)?;
        let codes = self.enable_two_step(account, code, now)?;
        self.challenges.lock().remove(&key);
        let (token, csrf) = self.open_session(account, now)?;
        Ok((codes, token, csrf))
    }

    /// The second step: an authenticator code (each works once) or a recovery code.
    pub fn verify_code(
        &self,
        (challenge, code): (&Secret<String>, &str),
        now: i64,
    ) -> Result<(Secret<String>, String), WebmailError> {
        let (key, account) = self.attempt(challenge, Purpose::Code, now)?;
        if !self.code_is_right(account, code.trim(), now)? {
            return Err(WebmailError::Wrong);
        }
        self.challenges.lock().remove(&key);
        self.open_session(account, now)
    }

    fn code_is_right(
        &self,
        account: AccountId,
        code: &str,
        now: i64,
    ) -> Result<bool, WebmailError> {
        let mut store = self.lock()?;
        let Some(state) = store.two_step(account)?.filter(|state| state.enabled) else {
            return Ok(false);
        };
        if code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit()) {
            let secret = self.secret(&state.sealed_secret)?;
            return match secret.matching_step(code, now) {
                Some(step) => Ok(store.use_two_step_step(account, step)?),
                None => Ok(false),
            };
        }
        Ok(store.use_recovery_code(account, &code.to_ascii_lowercase())?)
    }

    /// Two-step state, recovery codes left and app passwords (never their values).
    pub fn security(&self, account: AccountId) -> Result<Value, WebmailError> {
        let store = self.lock()?;
        let enabled = store.two_step(account)?.is_some_and(|state| state.enabled);
        let apps: Vec<Value> = store
            .app_passwords(account)?
            .into_iter()
            .map(|app| json!({ "id": app.id, "name": app.name, "created": app.created, "last_used": app.last_used }))
            .collect();
        Ok(json!({
            "two_step": enabled,
            "required": store.two_step_required(account)?,
            "recovery_codes_left": store.recovery_codes_left(account)?,
            "app_passwords": apps,
        }))
    }

    /// Starts turning two-step sign-in on (the password again first): a new secret to add to
    /// an authenticator, as text, link and QR code.
    pub async fn begin_two_step(
        &self,
        account: AccountId,
        password: Secret<String>,
        (peer, now): (IpAddr, i64),
    ) -> Result<TotpOffer, WebmailError> {
        let address = self.confirm_password(account, password, peer).await?;
        let secret = TotpSecret::generate().ok_or(WebmailError::Internal)?;
        let sealed = self
            .keys
            .seal(secret.bytes(), SECRET_PURPOSE)
            .map_err(|_| WebmailError::Internal)?;
        self.lock()?
            .offer_two_step(account, &sealed, now)
            .map_err(|error| match error {
                mailadmin_store::StoreError::RequestConflict => {
                    WebmailError::Invalid("two_step_on")
                }
                other => other.into(),
            })?;
        TotpOffer::for_issuer(&secret, address.as_str(), &self.hostname)
            .ok_or(WebmailError::Internal)
    }

    /// Turns two-step sign-in on with the first code from the authenticator; returns the
    /// recovery codes (shown once).
    pub fn enable_two_step(
        &self,
        account: AccountId,
        code: &str,
        now: i64,
    ) -> Result<Vec<String>, WebmailError> {
        let mut store = self.lock()?;
        let state = store
            .two_step(account)?
            .filter(|state| !state.enabled)
            .ok_or(WebmailError::Invalid("two_step_not_offered"))?;
        let step = self
            .secret(&state.sealed_secret)?
            .matching_step(code.trim(), now)
            .ok_or(WebmailError::Wrong)?;
        let codes = recovery_codes()?;
        let hashes: Vec<String> = codes.iter().map(|code| secret_hash(code)).collect();
        store.enable_two_step(account, (step, &hashes), now)?;
        Ok(codes)
    }

    /// Turns two-step sign-in off (the password again first); the normal password then works
    /// in mail apps again.
    pub async fn disable_two_step(
        &self,
        account: AccountId,
        password: Secret<String>,
        peer: IpAddr,
    ) -> Result<(), WebmailError> {
        self.confirm_password(account, password, peer).await?;
        let mut store = self.lock()?;
        if store.two_step_required(account)? {
            return Err(WebmailError::Invalid("two_step_required"));
        }
        store.disable_two_step(account)?;
        Ok(())
    }

    /// New recovery codes (the password again first); the old ones stop working.
    pub async fn renew_recovery_codes(
        &self,
        account: AccountId,
        password: Secret<String>,
        peer: IpAddr,
    ) -> Result<Vec<String>, WebmailError> {
        self.confirm_password(account, password, peer).await?;
        let mut store = self.lock()?;
        if !store.two_step(account)?.is_some_and(|state| state.enabled) {
            return Err(WebmailError::Invalid("two_step_off"));
        }
        let codes = recovery_codes()?;
        let hashes: Vec<String> = codes.iter().map(|code| secret_hash(code)).collect();
        store.replace_recovery_codes(account, &hashes)?;
        Ok(codes)
    }

    /// A new app password for a mail app (shown once); only while two-step sign-in is on.
    pub fn create_app_password(
        &self,
        account: AccountId,
        name: &str,
        now: i64,
    ) -> Result<(i64, String), WebmailError> {
        let name: String = name
            .trim()
            .chars()
            .filter(|character| !character.is_control())
            .take(MAX_APP_NAME)
            .collect();
        if name.is_empty() {
            return Err(WebmailError::Invalid("app_name"));
        }
        let mut store = self.lock()?;
        if !store.two_step(account)?.is_some_and(|state| state.enabled) {
            return Err(WebmailError::Invalid("two_step_off"));
        }
        if store.app_passwords(account)?.len() >= MAX_APP_PASSWORDS {
            return Err(WebmailError::Invalid("too_many_app_passwords"));
        }
        let password = grouped(
            &random_hex(APP_PASSWORD_BYTES).map_err(|_| WebmailError::Internal)?,
            5,
        );
        let id = store.create_app_password(account, (&name, &password), now)?;
        Ok((id, password))
    }

    /// Removes an app password: the mail app using it is signed out at its next sign-in.
    pub fn delete_app_password(&self, account: AccountId, id: i64) -> Result<(), WebmailError> {
        Ok(self.lock()?.delete_app_password(account, id)?)
    }

    /// What a mail app needs to connect: servers, ports, security and the user name, and
    /// whether the password there is an app password.
    pub fn connection(&self, account: AccountId) -> Result<Value, WebmailError> {
        let address = self.address(account)?;
        let app_passwords = self
            .lock()?
            .two_step(account)?
            .is_some_and(|state| state.enabled);
        Ok(json!({
            "incoming": { "protocol": "IMAP", "host": &*self.hostname, "port": IMAP_PORT, "security": "SSL/TLS", "username": address },
            "outgoing": { "protocol": "SMTP", "host": &*self.hostname, "port": SUBMISSION_PORT, "security": "STARTTLS", "username": address },
            "app_passwords": app_passwords,
        }))
    }

    async fn confirm_password(
        &self,
        account: AccountId,
        password: Secret<String>,
        peer: IpAddr,
    ) -> Result<Address, WebmailError> {
        let address =
            Address::parse(&self.address(account)?).map_err(|_| WebmailError::Internal)?;
        if self
            .check_password((Some(address.clone()), password), peer)
            .await?
            != account
        {
            return Err(WebmailError::Wrong);
        }
        Ok(address)
    }

    fn secret(&self, sealed: &str) -> Result<TotpSecret, WebmailError> {
        self.keys
            .open(sealed, SECRET_PURPOSE)
            .map(TotpSecret::from_bytes)
            .map_err(|_| WebmailError::Internal)
    }
}

fn recovery_codes() -> Result<Vec<String>, WebmailError> {
    (0..RECOVERY_CODES)
        .map(|_| {
            random_hex(RECOVERY_BYTES)
                .map(|hex| grouped(&hex, 4))
                .map_err(|_| WebmailError::Internal)
        })
        .collect()
}

/// `text` in groups of `size` joined by dashes, easier to read and type.
fn grouped(text: &str, size: usize) -> String {
    text.as_bytes()
        .chunks(size)
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_app_passwords_are_grouped_and_long() {
        assert_eq!(grouped("abcdefgh", 4), "abcd-efgh");
        let codes = recovery_codes().expect("codes");
        assert_eq!(codes.len(), RECOVERY_CODES);
        assert!(
            codes
                .iter()
                .all(|code| code.len() == 19 && code.matches('-').count() == 3),
            "{codes:?}"
        );
    }
}
