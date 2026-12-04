//! The dashboard's relay work (7.5, D-195): saving the Brevo login and API key sealed, testing
//! the connection and delivery to the owner, confirming receipt, the credit quota and the test
//! history. The rules and codes are the old `backend/relay.py`'s.

use std::sync::{Arc, Mutex, MutexGuard};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use http_body_util::Full;
use hyper::body::Bytes;
use mailadmin_core::{Address, Secret};
use mailadmin_net::{Envelope, HttpsClient, Outcome, RelayConnection};
use mailadmin_store::{
    AlertEvent, BudgetLimits, RelayChange, RelayTest, Reservation, SavedRelay, Store, TestPage,
};
use serde_json::Value;

use crate::notices::{Notice, alert, delivery_test, sign_in_code};
use crate::relay::{CREDENTIAL_PURPOSE, SavedRelaySource};
use crate::{SecretKeys, http::RequestId};

/// The only relay the dashboard accepts, as the old one did.
pub const RELAY_HOST: &str = "smtp-relay.brevo.com";
/// Submission with `STARTTLS`; the relay client speaks nothing else.
const RELAY_PORT: u16 = 587;
const API_KEY_PURPOSE: &str = "relay-api";
const QUOTA_URL: &str = "https://api.brevo.com/v3/account";
/// Limits of the quota call, as the old dashboard had them: 5 s and 64 KiB.
pub const QUOTA_LIMITS: mailadmin_net::HttpsLimits = mailadmin_net::HttpsLimits {
    total: std::time::Duration::from_secs(5),
    reply_bytes: 64 * 1024,
};
const SECRET_MAX_BYTES: usize = 4096;
const USERNAME_MAX_BYTES: usize = 256;
const PLAN_FIELD_MAX: usize = 64;
/// Delivery tests send real mail: 5 in 15 minutes, 3 of them from one client.
const SEND_BUDGET: BudgetLimits = BudgetLimits {
    total: 5,
    per_peer: 3,
    window: 900,
};

/// Why relay work was refused. Each maps to one code the UI knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DeskError {
    /// Not the Brevo host, or not port 587 or 465.
    #[error("invalid relay endpoint")]
    InvalidEndpoint,
    /// The TLS mode does not fit the port.
    #[error("invalid relay tls mode")]
    InvalidTlsMode,
    /// Port 465: the relay client speaks only `STARTTLS` on 587.
    #[error("submission requires starttls on 587")]
    StartTlsRequired,
    /// No account name.
    #[error("relay username required")]
    UsernameRequired,
    /// No SMTP key, now or saved before.
    #[error("relay credential required")]
    CredentialRequired,
    /// Too long or holds control characters.
    #[error("invalid text")]
    InvalidText,
    /// Nothing saved yet.
    #[error("relay not configured")]
    NotConfigured,
    /// Not an accepted test of the current settings to the owner.
    #[error("relay test not confirmable")]
    NotConfirmable,
    /// Too many tests; wait this many seconds.
    #[error("rate limited")]
    RateLimited(i64),
    /// Brevo did not answer usefully.
    #[error("quota unavailable")]
    QuotaUnavailable,
    /// The relay did not take the code mail.
    #[error("email delivery failed")]
    DeliveryFailed,
    /// A failure the client cannot fix.
    #[error("internal error")]
    Internal,
}

impl From<mailadmin_store::StoreError> for DeskError {
    fn from(_: mailadmin_store::StoreError) -> Self {
        Self::Internal
    }
}

impl From<crate::KeyError> for DeskError {
    fn from(_: crate::KeyError) -> Self {
        Self::Internal
    }
}

/// What the owner sends to save the relay. A missing secret keeps the saved one.
#[derive(Debug, Clone)]
pub struct RelayInput {
    /// Must be `smtp-relay.brevo.com`.
    pub host: String,
    /// 587 (465 is refused).
    pub port: u16,
    /// `starttls` for 587, `tls` for 465.
    pub tls_mode: String,
    /// The Brevo account name.
    pub username: String,
    /// The SMTP key, or `None` to keep the saved one.
    pub credential: Option<Secret<String>>,
    /// The API key for the quota, or `None` to keep the saved one.
    pub api_key: Option<Secret<String>>,
}

/// What the Settings page shows; secrets never leave sealed.
#[derive(Debug, Clone)]
pub struct RelayView {
    /// The saved relay, if any.
    pub saved: Option<SavedRelay>,
    /// Emailed codes can be sent: a delivery from the code sender is confirmed.
    pub codes_ready: bool,
    /// The newest tests from the code sender under the current revision.
    pub tests: Vec<RelayTest>,
}

/// How a test went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestReport {
    /// Its id, to confirm receipt with.
    pub id: String,
    /// The relay revision it tested.
    pub revision: i64,
    /// The relay took the connection and login.
    pub connection_ok: bool,
    /// The relay accepted the message.
    pub accepted: bool,
    /// Where the message went.
    pub recipient: String,
    /// Who it was from.
    pub sender: String,
}

/// One plan's credits, as Brevo reports them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credits {
    /// The plan type.
    pub plan: String,
    /// Credits left.
    pub credits: i64,
    /// What the credits count.
    pub credits_type: String,
}

/// The dashboard's relay work.
#[derive(Debug, Clone)]
pub struct RelayDesk {
    source: SavedRelaySource,
    store: Arc<Mutex<Store>>,
    keys: Arc<SecretKeys>,
    https: HttpsClient,
    /// The owner, who receives tests and codes.
    owner: String,
    /// Where tests and codes come from (the postmaster mailbox).
    code_sender: String,
    hostname: String,
}

/// The parts a relay desk is made of.
#[derive(Debug, Clone)]
pub struct DeskParts {
    /// The saved relay.
    pub source: SavedRelaySource,
    /// The shared store.
    pub store: Arc<Mutex<Store>>,
    /// The sealing keys.
    pub keys: Arc<SecretKeys>,
    /// The client for Brevo's API, with `QUOTA_LIMITS`.
    pub https: HttpsClient,
    /// The owner's address.
    pub owner: String,
    /// The postmaster mailbox tests and codes come from.
    pub code_sender: String,
    /// This server's name.
    pub hostname: String,
}

impl RelayDesk {
    /// Relay work over `parts`.
    #[must_use]
    pub fn new(parts: DeskParts) -> Self {
        Self {
            source: parts.source,
            store: parts.store,
            keys: parts.keys,
            https: parts.https,
            owner: parts.owner,
            code_sender: parts.code_sender,
            hostname: parts.hostname,
        }
    }

    /// The mailbox tests and emailed codes come from.
    #[must_use]
    pub fn code_sender(&self) -> &str {
        &self.code_sender
    }

    /// The owner, who receives tests and codes.
    #[must_use]
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// What the Settings page shows.
    pub fn view(&self) -> Result<RelayView, DeskError> {
        let store = self.lock()?;
        let saved = store.relay()?;
        let tests = match &saved {
            Some(relay) => store.recent_relay_tests(&self.code_sender, relay.revision, 10)?,
            None => Vec::new(),
        };
        let codes_ready = store.codes_deliverable(&self.code_sender, &self.owner)?;
        Ok(RelayView {
            saved,
            codes_ready,
            tests,
        })
    }

    /// Checks and saves new settings as the next revision.
    pub fn save(&self, input: &RelayInput, now: i64) -> Result<(), DeskError> {
        check_endpoint(input)?;
        check_text(&input.username, USERNAME_MAX_BYTES)?;
        if input.username.is_empty() {
            return Err(DeskError::UsernameRequired);
        }
        let previous = self.lock()?.relay()?;
        let sent = input
            .credential
            .as_ref()
            .map(|secret| secret.expose().as_str());
        let credential = self.secret(sent, previous.as_ref(), Kept::Login)?;
        if credential.is_empty() || credential.len() > SECRET_MAX_BYTES {
            return Err(DeskError::CredentialRequired);
        }
        let sent = input
            .api_key
            .as_ref()
            .map(|secret| secret.expose().as_str());
        let api_key = self.secret(sent, previous.as_ref(), Kept::ApiKey)?;
        check_text(&api_key, SECRET_MAX_BYTES)?;
        let sealed_credential = self.keys.seal(credential.as_bytes(), CREDENTIAL_PURPOSE)?;
        let sealed_key = self.keys.seal(api_key.as_bytes(), API_KEY_PURPOSE)?;
        let change = RelayChange {
            host: RELAY_HOST,
            port: RELAY_PORT,
            username: &input.username,
            credential: &sealed_credential,
            api_key: &sealed_key,
        };
        self.lock()?.save_relay(&change, now)?;
        Ok(())
    }

    /// Tests the saved relay: always the connection and login, and with `deliver` a real
    /// message from `sender` to the owner. Delivery tests spend the send budget of `peer`.
    pub async fn test(
        &self,
        (sender, deliver): (&Address, bool),
        peer: &str,
        now: i64,
    ) -> Result<TestReport, DeskError> {
        if deliver {
            self.reserve(peer, now)?;
        }
        let saved = self.lock()?.relay()?.ok_or(DeskError::NotConfigured)?;
        let settings = self.source.settings(&saved).ok_or(DeskError::Internal)?;
        let test = self.record(sender, saved.revision, now)?;
        let message = if deliver {
            Some(self.test_message(sender, &test.id, now)?)
        } else {
            None
        };
        let (connection_ok, accepted) = attempt(&settings, (sender, &self.owner), message).await;
        self.lock()?
            .finish_relay_test(&test.id, (connection_ok, accepted), now)?;
        Ok(TestReport {
            id: test.id,
            revision: saved.revision,
            connection_ok,
            accepted,
            recipient: self.owner.clone(),
            sender: sender.as_str().to_owned(),
        })
    }

    /// Mails an emailed sign-in code to the owner from the code sender. The caller spends the
    /// send budget first (`reserve_send`), before a new code replaces the one already sent.
    pub async fn send_code(&self, code: &Secret<String>, now: i64) -> Result<(), DeskError> {
        self.mail_owner(("code", now), |notice| sign_in_code(notice, code.expose()))
            .await
    }

    /// Mails an alert to the owner from the code sender (7.9, D-204), through the saved relay
    /// so that it never depends on the mail server it reports on.
    pub async fn send_alert(&self, event: &AlertEvent, now: i64) -> Result<(), DeskError> {
        self.mail_owner(("alert", now), |notice| alert(notice, event))
            .await
    }

    /// Sends what `compose` writes from the code sender to the owner through the saved relay.
    async fn mail_owner(
        &self,
        (kind, now): (&str, i64),
        compose: impl FnOnce(&Notice<'_>) -> std::io::Result<Vec<u8>>,
    ) -> Result<(), DeskError> {
        let saved = self.lock()?.relay()?.ok_or(DeskError::NotConfigured)?;
        let settings = self.source.settings(&saved).ok_or(DeskError::Internal)?;
        let sender = Address::parse(&self.code_sender).map_err(|_| DeskError::Internal)?;
        let unique = format!("{kind}.{}", random_hex()?);
        let notice = Notice {
            from: sender.as_str(),
            to: &self.owner,
            hostname: &self.hostname,
            now,
            unique: &unique,
        };
        let message = compose(&notice).map_err(|_| DeskError::Internal)?;
        match attempt(&settings, (&sender, &self.owner), Some(message)).await {
            (_, true) => Ok(()),
            _ => Err(DeskError::DeliveryFailed),
        }
    }

    /// Records that the owner received a test message.
    pub fn confirm(&self, test_id: &str, now: i64) -> Result<(), DeskError> {
        let recipients = (self.owner.as_str(), self.code_sender.as_str());
        if self.lock()?.confirm_relay_test(test_id, recipients, now)? {
            Ok(())
        } else {
            Err(DeskError::NotConfirmable)
        }
    }

    /// A page of a sender's tests.
    pub fn history(&self, sender: &Address, page: (i64, i64)) -> Result<TestPage, DeskError> {
        Ok(self.lock()?.relay_test_page(sender.as_str(), page)?)
    }

    /// Whether mail from `sender` is proved to arrive under the current settings: `confirmed`,
    /// `awaiting receipt`, `failed` or `unverified`, with its newest tests.
    pub fn readiness(&self, sender: &str) -> Result<(&'static str, Vec<RelayTest>), DeskError> {
        let store = self.lock()?;
        let Some(saved) = store.relay()? else {
            return Ok(("unverified", Vec::new()));
        };
        let tests = store.recent_relay_tests(sender, saved.revision, 5)?;
        // Confirmed once under these settings stays confirmed; the list shows only the newest.
        let state = if store.sender_confirmed(sender, saved.revision)? {
            "confirmed"
        } else if tests.iter().any(|test| test.accepted) {
            "awaiting receipt"
        } else if tests.is_empty() {
            "unverified"
        } else {
            "failed"
        };
        Ok((state, tests))
    }

    /// The credits Brevo reports, or `None` when no API key is saved.
    pub async fn quota(&self) -> Result<Option<Vec<Credits>>, DeskError> {
        let api_key = self.api_key()?;
        if api_key.is_empty() {
            return Ok(None);
        }
        let request = hyper::Request::get(QUOTA_URL)
            .header("api-key", api_key)
            .header("accept", "application/json")
            .body(Full::new(Bytes::new()))
            .map_err(|_| DeskError::Internal)?;
        let reply = self
            .https
            .send(request)
            .await
            .map_err(|_| DeskError::QuotaUnavailable)?;
        if reply.status != 200 {
            return Err(DeskError::QuotaUnavailable);
        }
        parse_quota(&reply.body).map(Some)
    }

    /// The saved Brevo API key, if one is saved (7.15: Brevo domain setup).
    pub fn brevo_api_key(&self) -> Result<Option<Secret<String>>, DeskError> {
        let key = self.api_key()?;
        Ok((!key.is_empty()).then(|| Secret::new(key)))
    }

    fn api_key(&self) -> Result<String, DeskError> {
        let Some(saved) = self.lock()?.relay()? else {
            return Ok(String::new());
        };
        let bytes = self.keys.open(&saved.api_key, API_KEY_PURPOSE)?;
        String::from_utf8(bytes).map_err(|_| DeskError::Internal)
    }

    /// The new secret, or the saved one when none was sent.
    fn secret(
        &self,
        sent: Option<&str>,
        previous: Option<&SavedRelay>,
        which: Kept,
    ) -> Result<String, DeskError> {
        if let Some(sent) = sent {
            return Ok(sent.to_owned());
        }
        let Some(previous) = previous else {
            return Ok(String::new());
        };
        let (sealed, purpose) = match which {
            Kept::Login => (&previous.credential, CREDENTIAL_PURPOSE),
            Kept::ApiKey => (&previous.api_key, API_KEY_PURPOSE),
        };
        let bytes = self.keys.open(sealed, purpose)?;
        String::from_utf8(bytes).map_err(|_| DeskError::Internal)
    }

    /// Spends one unit of the send budget of `peer` (5 in 15 minutes, 3 per client).
    pub fn reserve_send(&self, peer: &str, now: i64) -> Result<(), DeskError> {
        self.reserve(peer, now)
    }

    fn reserve(&self, peer: &str, now: i64) -> Result<(), DeskError> {
        let reservation = Reservation {
            bucket: "send",
            peer,
            limits: SEND_BUDGET,
            now,
        };
        match self.lock()?.reserve(&reservation)? {
            Some(seconds) => Err(DeskError::RateLimited(seconds)),
            None => Ok(()),
        }
    }

    fn record(&self, sender: &Address, revision: i64, now: i64) -> Result<RelayTest, DeskError> {
        let id = RequestId::generate().ok_or(DeskError::Internal)?;
        let test = RelayTest {
            id: id.as_str().to_owned(),
            revision,
            sender: sender.as_str().to_owned(),
            recipient: self.owner.clone(),
            connection_ok: false,
            accepted: false,
            confirmed: false,
            created: now,
        };
        self.lock()?.add_relay_test(&test)?;
        Ok(test)
    }

    fn test_message(&self, sender: &Address, id: &str, now: i64) -> Result<Vec<u8>, DeskError> {
        let unique = format!("test.{}", random_hex()?);
        let notice = Notice {
            from: sender.as_str(),
            to: &self.owner,
            hostname: &self.hostname,
            now,
            unique: &unique,
        };
        delivery_test(&notice, id).map_err(|_| DeskError::Internal)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Store>, DeskError> {
        self.store.lock().map_err(|_| DeskError::Internal)
    }
}

#[derive(Debug, Clone, Copy)]
enum Kept {
    Login,
    ApiKey,
}

/// Eight random bytes in hex, for `Message-ID`s.
fn random_hex() -> Result<String, DeskError> {
    let mut bytes = [0_u8; 8];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| DeskError::Internal)?;
    Ok(mailadmin_core::hex(&bytes))
}

fn check_endpoint(input: &RelayInput) -> Result<(), DeskError> {
    if input.host != RELAY_HOST || ![587, 465].contains(&input.port) {
        return Err(DeskError::InvalidEndpoint);
    }
    let expected = if input.port == 587 { "starttls" } else { "tls" };
    if input.tls_mode != expected {
        return Err(DeskError::InvalidTlsMode);
    }
    if input.port != RELAY_PORT {
        return Err(DeskError::StartTlsRequired);
    }
    Ok(())
}

fn check_text(text: &str, limit: usize) -> Result<(), DeskError> {
    if text.len() > limit || text.chars().any(char::is_control) {
        Err(DeskError::InvalidText)
    } else {
        Ok(())
    }
}

/// Connects and signs in; with a message, sends it to `recipient`. Returns whether the
/// connection worked and whether the message was accepted.
async fn attempt(
    settings: &mailadmin_net::RelaySettings,
    (sender, recipient): (&Address, &str),
    message: Option<Vec<u8>>,
) -> (bool, bool) {
    let Ok(mut connection) = RelayConnection::open(settings).await else {
        return (false, false);
    };
    let accepted = match (message, Address::parse(recipient)) {
        (Some(message), Ok(recipient)) => {
            let recipients = [recipient];
            let envelope = Envelope {
                sender: Some(sender),
                recipients: &recipients,
                message: &message,
            };
            let outcome = connection.send(envelope).await;
            matches!(outcome.as_deref(), Ok([Outcome::Sent]))
        }
        _ => false,
    };
    connection.close().await;
    (true, accepted)
}

/// Brevo's account reply: an object, or the quota is unavailable.
fn parse_quota(body: &[u8]) -> Result<Vec<Credits>, DeskError> {
    let account: Value = serde_json::from_slice(body).map_err(|_| DeskError::QuotaUnavailable)?;
    if account.is_object() {
        Ok(credits(&account))
    } else {
        Err(DeskError::QuotaUnavailable)
    }
}

/// The email credit fields of Brevo's account reply; contact details are never read.
fn credits(account: &Value) -> Vec<Credits> {
    let plans = account.get("plan").and_then(Value::as_array);
    plans
        .into_iter()
        .flatten()
        .filter_map(|plan| {
            let credits = plan.get("credits").and_then(Value::as_i64)?;
            let kind = plan.get("type").and_then(Value::as_str)?;
            let counted = plan.get("creditsType").and_then(Value::as_str)?;
            (credits >= 0 && kind != "sms").then(|| Credits {
                plan: kind.chars().take(PLAN_FIELD_MAX).collect(),
                credits,
                credits_type: counted.chars().take(PLAN_FIELD_MAX).collect(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(port: u16, mode: &str) -> RelayInput {
        RelayInput {
            host: RELAY_HOST.into(),
            port,
            tls_mode: mode.into(),
            username: "user".into(),
            credential: None,
            api_key: None,
        }
    }

    #[test]
    fn only_brevo_on_587_with_starttls_is_taken() {
        assert_eq!(check_endpoint(&input(587, "starttls")), Ok(()));
        assert_eq!(
            check_endpoint(&input(587, "tls")),
            Err(DeskError::InvalidTlsMode)
        );
        assert_eq!(
            check_endpoint(&input(465, "tls")),
            Err(DeskError::StartTlsRequired)
        );
        assert_eq!(
            check_endpoint(&input(25, "starttls")),
            Err(DeskError::InvalidEndpoint)
        );
        let mut other = input(587, "starttls");
        other.host = "smtp.example.org".into();
        assert_eq!(check_endpoint(&other), Err(DeskError::InvalidEndpoint));
    }

    #[test]
    fn a_reply_that_is_not_an_object_is_unavailable() {
        for body in [&b"[]"[..], b"null", b"12", b"not json"] {
            assert_eq!(parse_quota(body), Err(DeskError::QuotaUnavailable));
        }
        assert_eq!(parse_quota(b"{}"), Ok(Vec::new()));
    }

    #[test]
    fn debug_output_hides_the_secrets() {
        let mut secret = input(587, "starttls");
        secret.credential = Some(Secret::new("SMTP-SECRET".into()));
        secret.api_key = Some(Secret::new("API-SECRET".into()));
        let shown = format!("{secret:?}");
        assert!(
            !shown.contains("SMTP-SECRET") && !shown.contains("API-SECRET"),
            "{shown}"
        );
    }

    #[test]
    fn credits_keep_email_plans_and_drop_everything_else() {
        let account = serde_json::json!({
            "email": "owner@example.org",
            "companyName": "secret company",
            "plan": [
                { "type": "free", "credits": 300, "creditsType": "sendLimit" },
                { "type": "sms", "credits": 5, "creditsType": "sendLimit" },
                { "type": "payAsYouGo", "credits": -1, "creditsType": "sendLimit" },
                { "type": "x", "credits": "12", "creditsType": "sendLimit" },
                "not a plan"
            ]
        });
        assert_eq!(
            credits(&account),
            [Credits {
                plan: "free".into(),
                credits: 300,
                credits_type: "sendLimit".into()
            }]
        );
        assert_eq!(credits(&serde_json::json!({})), []);
    }
}
