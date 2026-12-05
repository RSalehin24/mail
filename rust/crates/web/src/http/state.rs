//! What every handler can reach, and the small helpers they share.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{FromRef, FromRequest, FromRequestParts, Json, Path, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use mailadmin_core::Secret;
use serde::de::DeserializeOwned;

use super::assets::Assets;
use super::error::ApiError;
use super::server::ClientAddress;
use crate::backups::BackupsDesk;
use crate::dns_setup::DnsSetup;
use crate::domains::DomainsDesk;
use crate::forwarding::ForwardingDesk;
use crate::mailboxes::Mailboxes;
use crate::monitor::Monitor;
use crate::recovery::RecoveryDesk;
use crate::relay_desk::RelayDesk;
use crate::sign_in::{AuthError, Authenticator, Need, SESSION_SECONDS};
use crate::site_setup::SiteSetup;
use crate::webmail::Webmail;

/// The session cookie (01-FRONTEND section 2.1): host-only, HTTPS-only, never readable by JS.
pub(crate) const COOKIE: &str = "__Host-mail_admin";
const CSRF_HEADER: &str = "x-csrf-token";

/// The dashboard's shared state.
#[derive(Debug, Clone)]
pub struct Dashboard {
    /// The built web UI.
    pub assets: Arc<Assets>,
    /// The owner's sign-in.
    pub auth: Authenticator,
    /// Mailbox work.
    pub mailboxes: Mailboxes,
    /// Relay settings, tests and quota.
    pub relay: RelayDesk,
    /// Forwarding rules.
    pub forwarding: ForwardingDesk,
    /// Domains and their checks.
    pub domains: DomainsDesk,
    /// Automatic DNS and Brevo setup of subdomains (7.15).
    pub dns_setup: DnsSetup,
    /// The Setup checklist (R9 10.2); `None` where the server has no such work (tests).
    pub site_setup: Option<SiteSetup>,
    /// Host numbers and alerts.
    pub monitor: Monitor,
    /// Deleted mailboxes.
    pub recovery: RecoveryDesk,
    /// The backup catalog.
    pub backups: BackupsDesk,
    /// The server's name, which mail clients connect to.
    pub hostname: String,
    /// The webmail (R9 10.4); `None` where the server has none (tests of other routes).
    pub webmail: Option<Webmail>,
}

impl FromRef<Dashboard> for Arc<Assets> {
    fn from_ref(dashboard: &Dashboard) -> Self {
        Arc::clone(&dashboard.assets)
    }
}

/// A JSON body of a closed schema: unknown fields and wrong types are `422 invalid_request`.
#[derive(Debug)]
pub(crate) struct Body<T>(pub(crate) T);

impl<S, T> FromRequest<S> for Body<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        Json::<T>::from_request(request, state)
            .await
            .map(|Json(value)| Self(value))
            .map_err(|_| ApiError::INVALID_REQUEST)
    }
}

/// A mailbox address from the path, percent-decoded; a path that cannot be decoded is a JSON
/// `400 invalid_address`, never axum's plain-text refusal.
#[derive(Debug)]
pub(crate) struct EmailPath(pub(crate) String);

impl<S> FromRequestParts<S> for EmailPath
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Path::<String>::from_request_parts(parts, state)
            .await
            .map(|Path(email)| Self(email))
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_address"))
    }
}

/// Route layer of every protected route: no session, no further look at the request, as the
/// old dashboard's dependency ran before its body checks.
pub(crate) async fn require_session(
    State(dashboard): State<Dashboard>,
    request: Request,
    next: Next,
) -> Response {
    match authorized(&dashboard, request.headers(), (Need::Session, false)).await {
        Ok(_) => next.run(request).await,
        Err(error) => error.into_response(),
    }
}

/// Refuses text longer than `limit` characters, as the old schemas' `max_length` did.
pub(crate) fn within(text: &str, limit: usize) -> Result<(), ApiError> {
    if text.chars().count() > limit {
        Err(ApiError::INVALID_REQUEST)
    } else {
        Ok(())
    }
}

/// Unix time now.
pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
        .unwrap_or_default()
}

/// The client address hyper recorded for the request.
pub(crate) fn peer(client: Option<&ClientAddress>) -> Result<String, ApiError> {
    client
        .map(|client| client.0.to_string())
        .ok_or(ApiError::PEER_UNAVAILABLE)
}

/// Runs blocking sign-in work (Argon2id, SQLite) on the blocking pool.
pub(crate) async fn blocking<T, Work>(work: Work) -> Result<T, ApiError>
where
    T: Send + 'static,
    Work: FnOnce() -> Result<T, AuthError> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result.map_err(refusal),
        Err(_) => Err(ApiError::INTERNAL_ERROR),
    }
}

/// The session cookie's value, if the request carries one.
pub(crate) fn session_cookie(headers: &HeaderMap) -> Option<Secret<String>> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| Secret::new(value.to_owned()))
}

/// Checks the session for what the route needs; a state change must also carry the session's
/// CSRF token (D-155). Returns the cookie value.
pub(crate) async fn authorized(
    dashboard: &Dashboard,
    headers: &HeaderMap,
    (need, changes_state): (Need, bool),
) -> Result<Secret<String>, ApiError> {
    let token = session_cookie(headers).ok_or(ApiError::AUTHENTICATION_REQUIRED)?;
    let (auth, checked) = (dashboard.auth.clone(), token.clone());
    blocking(move || auth.session(&checked, need, now())).await?;
    if changes_state {
        let offered = headers
            .get(CSRF_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if !dashboard.auth.csrf_matches(&token, offered) {
            return Err(ApiError::INVALID_CSRF_TOKEN);
        }
    }
    Ok(token)
}

/// A JSON reply that sets the session cookie.
pub(crate) fn with_cookie(body: serde_json::Value, token: &Secret<String>) -> Response {
    let cookie = format!(
        "{COOKIE}={}; Max-Age={SESSION_SECONDS}; Path=/; Secure; HttpOnly; SameSite=Strict",
        token.expose()
    );
    set_cookie(body, &cookie)
}

/// A JSON reply that clears the session cookie.
pub(crate) fn clearing_cookie(body: serde_json::Value) -> Response {
    let cookie = format!("{COOKIE}=\"\"; Max-Age=0; Path=/; Secure; HttpOnly; SameSite=Strict");
    set_cookie(body, &cookie)
}

fn set_cookie(body: serde_json::Value, cookie: &str) -> Response {
    let mut response = Json(body).into_response();
    match HeaderValue::from_str(cookie) {
        Ok(value) => {
            response.headers_mut().insert(header::SET_COOKIE, value);
            response
        }
        Err(_) => ApiError::INTERNAL_ERROR.into_response(),
    }
}

/// The code the UI knows for each sign-in refusal.
pub(crate) fn refusal(error: AuthError) -> ApiError {
    let (status, code) = match error {
        AuthError::Failed => (StatusCode::UNAUTHORIZED, "authentication_failed"),
        AuthError::Required => return ApiError::AUTHENTICATION_REQUIRED,
        AuthError::RecentRequired => (StatusCode::FORBIDDEN, "recent_authentication_required"),
        AuthError::ConfirmationRequired => {
            (StatusCode::FORBIDDEN, "password_confirmation_required")
        }
        AuthError::RateLimited(seconds) => {
            let wait = u64::try_from(seconds).unwrap_or(1);
            return ApiError::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited").retry_after(wait);
        }
        AuthError::Unavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "authentication_unavailable",
        ),
        AuthError::ReplacementExpired => (StatusCode::FORBIDDEN, "replacement_expired"),
        AuthError::EmailUnavailable => (StatusCode::FORBIDDEN, "email_otp_unavailable"),
        AuthError::ResendLimited(seconds) => {
            let wait = u64::try_from(seconds).unwrap_or(1);
            return ApiError::new(StatusCode::TOO_MANY_REQUESTS, "otp_resend_limited")
                .retry_after(wait);
        }
        AuthError::DeliveryUnconfirmed => {
            (StatusCode::CONFLICT, "email_delivery_confirmation_required")
        }
        AuthError::InvalidPassword => (StatusCode::BAD_REQUEST, "invalid_master_password"),
        AuthError::SetupClosed => (StatusCode::FORBIDDEN, "setup_closed"),
        AuthError::SetupDenied => (StatusCode::FORBIDDEN, "setup_denied"),
        AuthError::Internal => return ApiError::INTERNAL_ERROR,
    };
    ApiError::new(status, code)
}
