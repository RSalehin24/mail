//! Webmail routes (R9 10.4, 11-PRODUCT 4a), served only by the webmail's name: a mailbox user
//! signs in with address and password and reads, flags, moves, deletes and labels their own
//! mail. The session cookie is the webmail's own; changes carry its CSRF token.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::to_bytes;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Extension, FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use mailadmin_core::Secret;
use mailadmin_store::AccountId;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::boundary::{UPLOAD_LIMIT, UPLOAD_PATH};
use super::error::ApiError;
use super::server::ClientAddress;
use super::state::{Body, Dashboard, now, within};
use super::webmail_events::{Events, Signals, StateCheck};
use crate::webmail::{Composed, Login, Source, Webmail, WebmailError};

/// The webmail's session cookie: host-only on `mail.<domain>`, never readable by scripts.
const COOKIE: &str = "__Host-webmail";
const CSRF_HEADER: &str = "x-csrf-token";
/// The cookie outlives no session (sessions end after twelve hours at most).
const COOKIE_SECONDS: i64 = 12 * 60 * 60;
/// How long a client waits after too many failed sign-ins.
const RETRY_SECONDS: u64 = 60;
const DEFAULT_PAGE: i64 = 50;
const MAX_SEARCH_CHARACTERS: usize = 256;
/// How long an upload may take to arrive (18 MiB at about 1 Mbit/s).
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const MAX_SUBJECT_CHARACTERS: usize = 998;
const MAX_ADDRESS_CHARACTERS: usize = 256;
/// An HTML body may only style itself and show embedded images; it runs nothing, loads
/// nothing and can only be framed by the webmail.
const HTML_POLICY: &str = "sandbox; default-src 'none'; style-src 'unsafe-inline'; \
    img-src data:; frame-ancestors 'self'";
/// The same, with remote images the user asked to see.
const HTML_POLICY_WITH_IMAGES: &str = "sandbox; default-src 'none'; \
    style-src 'unsafe-inline'; img-src data: https:; frame-ancestors 'self'";

/// The webmail routes, below `/api/webmail`.
pub(crate) fn routes() -> Router<Dashboard> {
    Router::new()
        .route("/api/webmail/login", post(login))
        .route("/api/webmail/login/code", post(login_code))
        .route("/api/webmail/login/setup", post(login_setup_offer))
        .route("/api/webmail/login/setup/enable", post(login_setup_enable))
        .route("/api/webmail/security", get(security))
        .route("/api/webmail/connection", get(connection))
        .route("/api/webmail/two-step/begin", post(begin_two_step))
        .route("/api/webmail/two-step/enable", post(enable_two_step))
        .route("/api/webmail/two-step/disable", post(disable_two_step))
        .route("/api/webmail/recovery-codes", post(renew_recovery_codes))
        .route("/api/webmail/app-passwords", post(create_app_password))
        .route(
            "/api/webmail/app-passwords/{id}",
            axum::routing::delete(delete_app_password),
        )
        .route("/api/webmail/logout", post(logout))
        .route("/api/webmail/session", get(session))
        .route("/api/webmail/mailbox", get(mailbox))
        .route("/api/webmail/events", get(events))
        .route("/api/webmail/messages", get(list))
        .route(
            "/api/webmail/messages/{id}",
            get(message).patch(set_flags).delete(delete),
        )
        .route("/api/webmail/messages/{id}/html", get(html))
        .route("/api/webmail/messages/{id}/conversation", get(conversation))
        .route("/api/webmail/settings", get(settings).patch(save_settings))
        .route("/api/webmail/password", post(change_password))
        .route("/api/webmail/messages/{id}/move", post(move_to))
        .route(
            "/api/webmail/messages/{id}/attachments/{index}",
            get(attachment),
        )
        .route(
            "/api/webmail/messages/{id}/labels/{label}",
            put(label_on).delete(label_off),
        )
        .route("/api/webmail/send", post(send))
        .route("/api/webmail/drafts", post(save_draft))
        .route(UPLOAD_PATH, post(upload))
        .route("/api/webmail/labels", post(create_label))
        .route(
            "/api/webmail/labels/{label}/senders",
            post(add_label_sender).delete(remove_label_sender),
        )
        .route(
            "/api/webmail/labels/{label}",
            axum::routing::patch(rename_label).delete(delete_label),
        )
}

type Reply = Result<Response, ApiError>;

fn reply(body: Value) -> Reply {
    Ok(axum::Json(body).into_response())
}

fn refusal(error: WebmailError) -> ApiError {
    let (status, code) = match error {
        WebmailError::Wrong => (StatusCode::UNAUTHORIZED, "authentication_failed"),
        WebmailError::Wait => {
            return ApiError::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited")
                .retry_after(RETRY_SECONDS);
        }
        WebmailError::NoSession => return ApiError::AUTHENTICATION_REQUIRED,
        WebmailError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
        WebmailError::Invalid("page") => (StatusCode::BAD_REQUEST, "invalid_page"),
        WebmailError::Invalid("label") => (StatusCode::BAD_REQUEST, "invalid_label"),
        WebmailError::Invalid("two_step_on") => (StatusCode::CONFLICT, "two_step_on"),
        WebmailError::Invalid("two_step_required") => (StatusCode::CONFLICT, "two_step_required"),
        WebmailError::Invalid("two_step_off") => (StatusCode::CONFLICT, "two_step_off"),
        WebmailError::Invalid("two_step_not_offered") => {
            (StatusCode::CONFLICT, "two_step_not_offered")
        }
        WebmailError::Invalid("app_name") => (StatusCode::BAD_REQUEST, "invalid_name"),
        WebmailError::Invalid("too_many_app_passwords") => {
            (StatusCode::CONFLICT, "too_many_app_passwords")
        }
        WebmailError::Invalid("password") => (StatusCode::BAD_REQUEST, "invalid_mailbox_password"),
        WebmailError::Invalid("settings") => (StatusCode::BAD_REQUEST, "invalid_text"),
        WebmailError::Invalid("recipient") => (StatusCode::BAD_REQUEST, "invalid_recipient"),
        WebmailError::Invalid("upload_type") => (StatusCode::BAD_REQUEST, "invalid_upload_type"),
        WebmailError::Invalid("uploads_too_large") => {
            (StatusCode::PAYLOAD_TOO_LARGE, "uploads_too_large")
        }
        WebmailError::Invalid(_) => (StatusCode::UNPROCESSABLE_ENTITY, "unreadable_message"),
        WebmailError::LabelExists => (StatusCode::CONFLICT, "label_exists"),
        WebmailError::NotSent(code @ ("sending_limit" | "try_later")) => {
            return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, code).retry_after(RETRY_SECONDS);
        }
        WebmailError::NotSent(code) => (StatusCode::UNPROCESSABLE_ENTITY, code),
        WebmailError::Internal => return ApiError::INTERNAL_ERROR,
    };
    ApiError::new(status, code)
}

fn webmail(dashboard: &Dashboard) -> Result<Webmail, ApiError> {
    dashboard
        .webmail
        .clone()
        .ok_or(ApiError::WEBMAIL_UNAVAILABLE)
}

/// Runs store and parsing work on the blocking pool.
async fn blocking<T, Work>(work: Work) -> Result<T, ApiError>
where
    T: Send + 'static,
    Work: FnOnce() -> Result<T, WebmailError> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result.map_err(refusal),
        Err(_) => Err(ApiError::INTERNAL_ERROR),
    }
}

/// A signed-in mailbox user; a state change must also carry the session's CSRF token.
struct User {
    webmail: Webmail,
    account: AccountId,
    token: Secret<String>,
}

impl FromRequestParts<Dashboard> for User {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        dashboard: &Dashboard,
    ) -> Result<Self, Self::Rejection> {
        let webmail = webmail(dashboard)?;
        let token = session_cookie(&parts.headers).ok_or(ApiError::AUTHENTICATION_REQUIRED)?;
        let (checked, session) = (webmail.clone(), token.clone());
        let account = blocking(move || checked.session(&session, now())).await?;
        let changes_state = parts.method != Method::GET && parts.method != Method::HEAD;
        if changes_state {
            let offered = parts
                .headers
                .get(CSRF_HEADER)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default();
            if !webmail.csrf_matches(&token, offered) {
                return Err(ApiError::INVALID_CSRF_TOKEN);
            }
        }
        Ok(Self {
            webmail,
            account,
            token,
        })
    }
}

fn session_cookie(headers: &HeaderMap) -> Option<Secret<String>> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| Secret::new(value.to_owned()))
}

fn with_cookie(mut response: Response, value: &str, max_age: i64) -> Response {
    let cookie =
        format!("{COOKIE}={value}; Max-Age={max_age}; Path=/; Secure; HttpOnly; SameSite=Strict");
    match HeaderValue::from_str(&cookie) {
        Ok(cookie) => {
            response.headers_mut().insert(header::SET_COOKIE, cookie);
            response
        }
        Err(_) => ApiError::INTERNAL_ERROR.into_response(),
    }
}

/// A message id (and a second number) from the path; a bad one is `404 not_found`.
struct Ids<T>(T);

impl<T> FromRequestParts<Dashboard> for Ids<T>
where
    T: serde::de::DeserializeOwned + Send,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        dashboard: &Dashboard,
    ) -> Result<Self, Self::Rejection> {
        let path: Result<Path<T>, PathRejection> = Path::from_request_parts(parts, dashboard).await;
        path.map(|Path(ids)| Self(ids))
            .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, "not_found"))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoginRequest {
    email: String,
    password: String,
}

async fn login(
    State(dashboard): State<Dashboard>,
    client: Option<Extension<ClientAddress>>,
    body: Body<LoginRequest>,
) -> Reply {
    let Body(request) = body;
    within(&request.email, 256)?;
    within(&request.password, 1024)?;
    let webmail = webmail(&dashboard)?;
    let Some(Extension(ClientAddress(peer))) = client else {
        return Err(ApiError::PEER_UNAVAILABLE);
    };
    let password = Secret::new(request.password);
    match webmail
        .sign_in((&request.email, password), peer, now())
        .await
        .map_err(refusal)?
    {
        Login::Session(token, csrf) => Ok(signed_in(&token, &csrf)),
        Login::Code(challenge) => {
            reply(json!({ "two_step": true, "challenge": challenge.expose() }))
        }
        Login::Setup(challenge) => {
            reply(json!({ "two_step_setup": true, "challenge": challenge.expose() }))
        }
    }
}

fn signed_in(token: &Secret<String>, csrf: &str) -> Response {
    let body = axum::Json(json!({ "authenticated": true, "csrf": csrf })).into_response();
    with_cookie(body, token.expose(), COOKIE_SECONDS)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeRequest {
    challenge: String,
    code: String,
}

/// The second step of a sign-in: an authenticator code or a recovery code.
async fn login_code(State(dashboard): State<Dashboard>, body: Body<CodeRequest>) -> Reply {
    let Body(request) = body;
    within(&request.challenge, 128)?;
    within(&request.code, 64)?;
    let webmail = webmail(&dashboard)?;
    let challenge = Secret::new(request.challenge);
    let (token, csrf) =
        blocking(move || webmail.verify_code((&challenge, &request.code), now())).await?;
    Ok(signed_in(&token, &csrf))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChallengeOnly {
    challenge: String,
}

/// A required setup at sign-in (D-264): the secret to add to an authenticator.
async fn login_setup_offer(State(dashboard): State<Dashboard>, body: Body<ChallengeOnly>) -> Reply {
    let Body(request) = body;
    within(&request.challenge, 128)?;
    let webmail = webmail(&dashboard)?;
    let challenge = Secret::new(request.challenge);
    let offer = blocking(move || webmail.setup_offer(&challenge, now())).await?;
    reply(json!({ "secret": offer.secret, "uri": offer.uri, "qr": offer.qr }))
}

/// The first code turns it on: the recovery codes, and the user is signed in.
async fn login_setup_enable(State(dashboard): State<Dashboard>, body: Body<CodeRequest>) -> Reply {
    let Body(request) = body;
    within(&request.challenge, 128)?;
    within(&request.code, 16)?;
    let webmail = webmail(&dashboard)?;
    let challenge = Secret::new(request.challenge);
    let (codes, token, csrf) =
        blocking(move || webmail.setup_enable((&challenge, &request.code), now())).await?;
    let body = axum::Json(json!({ "authenticated": true, "csrf": csrf, "recovery_codes": codes }))
        .into_response();
    Ok(with_cookie(body, token.expose(), COOKIE_SECONDS))
}

async fn security(user: User) -> Reply {
    let User {
        webmail, account, ..
    } = user;
    reply(blocking(move || webmail.security(account)).await?)
}

async fn connection(user: User) -> Reply {
    let User {
        webmail, account, ..
    } = user;
    reply(blocking(move || webmail.connection(account)).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordOnly {
    password: String,
}

fn client_ip(client: Option<Extension<ClientAddress>>) -> Result<std::net::IpAddr, ApiError> {
    client
        .map(|Extension(ClientAddress(peer))| peer)
        .ok_or(ApiError::PEER_UNAVAILABLE)
}

async fn begin_two_step(
    user: User,
    client: Option<Extension<ClientAddress>>,
    body: Body<PasswordOnly>,
) -> Reply {
    let Body(request) = body;
    within(&request.password, 1024)?;
    let peer = client_ip(client)?;
    let offer = user
        .webmail
        .begin_two_step(user.account, Secret::new(request.password), (peer, now()))
        .await
        .map_err(refusal)?;
    reply(json!({ "secret": offer.secret, "uri": offer.uri, "qr": offer.qr }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeOnly {
    code: String,
}

async fn enable_two_step(user: User, body: Body<CodeOnly>) -> Reply {
    let Body(request) = body;
    within(&request.code, 16)?;
    let User {
        webmail, account, ..
    } = user;
    let codes = blocking(move || webmail.enable_two_step(account, &request.code, now())).await?;
    reply(json!({ "two_step": true, "recovery_codes": codes }))
}

async fn disable_two_step(
    user: User,
    client: Option<Extension<ClientAddress>>,
    body: Body<PasswordOnly>,
) -> Reply {
    let Body(request) = body;
    within(&request.password, 1024)?;
    let peer = client_ip(client)?;
    user.webmail
        .disable_two_step(user.account, Secret::new(request.password), peer)
        .await
        .map_err(refusal)?;
    reply(json!({ "two_step": false }))
}

async fn renew_recovery_codes(
    user: User,
    client: Option<Extension<ClientAddress>>,
    body: Body<PasswordOnly>,
) -> Reply {
    let Body(request) = body;
    within(&request.password, 1024)?;
    let peer = client_ip(client)?;
    let codes = user
        .webmail
        .renew_recovery_codes(user.account, Secret::new(request.password), peer)
        .await
        .map_err(refusal)?;
    reply(json!({ "recovery_codes": codes }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppRequest {
    name: String,
}

async fn create_app_password(user: User, body: Body<AppRequest>) -> Reply {
    let Body(request) = body;
    within(&request.name, 256)?;
    let User {
        webmail, account, ..
    } = user;
    let (id, password) =
        blocking(move || webmail.create_app_password(account, &request.name, now())).await?;
    reply(json!({ "id": id, "password": password }))
}

async fn delete_app_password(user: User, Ids(id): Ids<i64>) -> Reply {
    let User {
        webmail, account, ..
    } = user;
    blocking(move || webmail.delete_app_password(account, id)).await?;
    reply(json!({ "deleted": true }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

async fn logout(user: User, _: Body<Empty>) -> Reply {
    let User { webmail, token, .. } = user;
    blocking(move || webmail.logout(&token)).await?;
    let body = axum::Json(json!({ "authenticated": false })).into_response();
    Ok(with_cookie(body, "\"\"", 0))
}

async fn session(user: User) -> Reply {
    let csrf = user.webmail.csrf_token(&user.token);
    let User {
        webmail, account, ..
    } = user;
    let address = blocking(move || webmail.address(account)).await?;
    reply(json!({ "authenticated": true, "address": address, "csrf": csrf }))
}

/// Server-sent events: `changed` whenever mail changed (see `webmail_events`).
async fn events(user: User) -> Reply {
    let User {
        webmail,
        account,
        token,
    } = user;
    let signals = Signals {
        changes: webmail.listen(),
        stopping: webmail.stopping(),
    };
    let watched = webmail.clone();
    let check: StateCheck = Arc::new(move || {
        // A store failure ends the stream; the browser reconnects through the session check.
        watched
            .stream_state((&token, account), now())
            .ok()
            .flatten()
    });
    let first_check = Arc::clone(&check);
    let first = tokio::task::spawn_blocking(move || first_check())
        .await
        .map_err(|_| ApiError::INTERNAL_ERROR)?
        .ok_or(ApiError::AUTHENTICATION_REQUIRED)?;
    let body = axum::body::Body::new(Events::new(signals, (check, first)));
    let headers = [
        (header::CONTENT_TYPE, "text/event-stream"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    Ok((headers, body).into_response())
}

async fn mailbox(user: User) -> Reply {
    let User {
        webmail, account, ..
    } = user;
    reply(blocking(move || webmail.mailbox(account)).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListQuery {
    folder: Option<i64>,
    label: Option<i64>,
    q: Option<String>,
    #[serde(default)]
    unread: bool,
    #[serde(default)]
    offset: i64,
    limit: Option<i64>,
}

impl ListQuery {
    /// Exactly one of folder, label and search.
    fn source(self) -> Result<(Source, (i64, i64)), ApiError> {
        let page = (self.offset, self.limit.unwrap_or(DEFAULT_PAGE));
        let source = match (self.folder, self.label, self.q, self.unread) {
            (Some(folder), None, None, false) => Source::Folder(folder),
            (None, Some(label), None, false) => Source::Label(label),
            (None, None, Some(query), false) => {
                within(&query, MAX_SEARCH_CHARACTERS)?;
                Source::Search(query)
            }
            (None, None, None, true) => Source::Unread,
            _ => return Err(ApiError::INVALID_REQUEST),
        };
        Ok((source, page))
    }
}

async fn list(user: User, query: Result<Query<ListQuery>, QueryRejection>) -> Reply {
    let Query(query) = query.map_err(|_| ApiError::INVALID_REQUEST)?;
    let (source, page) = query.source()?;
    let User {
        webmail, account, ..
    } = user;
    reply(blocking(move || webmail.list(account, &source, page)).await?)
}

async fn conversation(user: User, Ids(id): Ids<i64>) -> Reply {
    let User {
        webmail, account, ..
    } = user;
    reply(blocking(move || webmail.conversation(account, id)).await?)
}

async fn settings(user: User) -> Reply {
    let User {
        webmail, account, ..
    } = user;
    reply(blocking(move || webmail.settings(account)).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsRequest {
    display_name: String,
    signature: String,
}

async fn save_settings(user: User, body: Body<SettingsRequest>) -> Reply {
    let Body(request) = body;
    let User {
        webmail, account, ..
    } = user;
    blocking(move || {
        webmail.save_settings(account, (&request.display_name, &request.signature), now())
    })
    .await?;
    reply(json!({ "saved": true }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordRequest {
    current: String,
    new: String,
}

/// A new password ends every session of the account; this browser gets a fresh one.
async fn change_password(
    user: User,
    client: Option<Extension<ClientAddress>>,
    body: Body<PasswordRequest>,
) -> Reply {
    let Body(request) = body;
    within(&request.current, 1024)?;
    within(&request.new, 1024)?;
    let Some(Extension(ClientAddress(peer))) = client else {
        return Err(ApiError::PEER_UNAVAILABLE);
    };
    let User {
        webmail, account, ..
    } = user;
    let passwords = (Secret::new(request.current), Secret::new(request.new));
    let (token, csrf) = webmail
        .change_password(account, passwords, (peer, now()))
        .await
        .map_err(refusal)?;
    let body = axum::Json(json!({ "changed": true, "csrf": csrf })).into_response();
    Ok(with_cookie(body, token.expose(), COOKIE_SECONDS))
}

async fn message(user: User, Ids(id): Ids<i64>) -> Reply {
    let User {
        webmail, account, ..
    } = user;
    reply(blocking(move || webmail.message(account, id)).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HtmlQuery {
    #[serde(default)]
    images: bool,
}

/// The HTML body on its own, for a sandboxed frame: scripts, forms, plugins and every load but
/// inline styles and embedded images (remote ones when asked) are refused by its policy.
async fn html(
    user: User,
    Ids(id): Ids<i64>,
    query: Result<Query<HtmlQuery>, QueryRejection>,
) -> Reply {
    let Query(query) = query.map_err(|_| ApiError::INVALID_REQUEST)?;
    let User {
        webmail, account, ..
    } = user;
    let body = blocking(move || webmail.html(account, id))
        .await?
        .ok_or(ApiError::new(StatusCode::NOT_FOUND, "not_found"))?;
    let policy = if query.images {
        HTML_POLICY_WITH_IMAGES
    } else {
        HTML_POLICY
    };
    let headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CONTENT_SECURITY_POLICY, policy),
        (header::X_FRAME_OPTIONS, "SAMEORIGIN"),
        (header::CACHE_CONTROL, "private, no-store"),
        // Links in mail must not be looked up before they are clicked.
        (HeaderName::from_static("x-dns-prefetch-control"), "off"),
    ];
    Ok((headers, body).into_response())
}

/// An attachment, always as a download of opaque bytes so no browser renders it here.
async fn attachment(user: User, Ids((id, index)): Ids<(i64, usize)>) -> Reply {
    let User {
        webmail, account, ..
    } = user;
    let (name, _, bytes) = blocking(move || webmail.attachment(account, (id, index))).await?;
    let disposition = format!("attachment; filename*=UTF-8''{}", encode_filename(&name));
    let disposition = HeaderValue::from_str(&disposition).map_err(|_| ApiError::INTERNAL_ERROR)?;
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_DISPOSITION, disposition);
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
}

/// RFC 5987 encoding: unreserved characters kept, every other byte as `%XX`.
fn encode_filename(name: &str) -> String {
    name.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FlagsRequest {
    seen: Option<bool>,
    starred: Option<bool>,
}

async fn set_flags(user: User, Ids(id): Ids<i64>, body: Body<FlagsRequest>) -> Reply {
    let Body(request) = body;
    let User {
        webmail, account, ..
    } = user;
    let flags = (request.seen, request.starred);
    blocking(move || webmail.set_flags(account, id, flags)).await?;
    reply(json!({ "updated": true }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MoveRequest {
    folder: i64,
}

async fn move_to(user: User, Ids(id): Ids<i64>, body: Body<MoveRequest>) -> Reply {
    let Body(request) = body;
    let User {
        webmail, account, ..
    } = user;
    blocking(move || webmail.move_to(account, id, request.folder)).await?;
    reply(json!({ "moved": true }))
}

async fn delete(user: User, Ids(id): Ids<i64>) -> Reply {
    let User {
        webmail, account, ..
    } = user;
    blocking(move || webmail.delete(account, id)).await?;
    reply(json!({ "deleted": true }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ComposeRequest {
    #[serde(default)]
    to: Vec<String>,
    #[serde(default)]
    cc: Vec<String>,
    #[serde(default)]
    bcc: Vec<String>,
    #[serde(default)]
    subject: String,
    #[serde(default)]
    text: String,
    in_reply_to: Option<i64>,
    forward: Option<i64>,
    draft: Option<i64>,
    #[serde(default)]
    draft_attachments: Vec<usize>,
    #[serde(default)]
    attachments: Vec<i64>,
}

impl ComposeRequest {
    /// The body limit bounds the text; each address and the subject are bounded here.
    fn composed(self) -> Result<Composed, ApiError> {
        within(&self.subject, MAX_SUBJECT_CHARACTERS)?;
        for address in self.to.iter().chain(&self.cc).chain(&self.bcc) {
            within(address, MAX_ADDRESS_CHARACTERS)?;
        }
        Ok(Composed {
            to: self.to,
            cc: self.cc,
            bcc: self.bcc,
            subject: self.subject,
            text: self.text,
            in_reply_to: self.in_reply_to,
            forward: self.forward,
            draft: self.draft,
            draft_attachments: self.draft_attachments,
            attachments: self.attachments,
        })
    }
}

async fn send(user: User, body: Body<ComposeRequest>) -> Reply {
    let composed = body.0.composed()?;
    let User {
        webmail, account, ..
    } = user;
    let sent = blocking(move || webmail.send(account, &composed)).await?;
    reply(json!({ "sent": true, "copy": sent }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadQuery {
    #[serde(default)]
    name: String,
    #[serde(default, rename = "type")]
    content_type: String,
}

/// A file for a message being written: the raw bytes, its name and type in the query.
/// The body is read here, after the session check (the guard leaves it unread), so only a
/// signed-in user can hold one of the few upload slots.
async fn upload(
    user: User,
    query: Result<Query<UploadQuery>, QueryRejection>,
    body: axum::body::Body,
) -> Reply {
    let Query(query) = query.map_err(|_| ApiError::INVALID_REQUEST)?;
    let User {
        webmail, account, ..
    } = user;
    let _slot = webmail.upload_slot().ok_or(ApiError::WORK_OVERLOADED)?;
    let body = timeout(UPLOAD_TIMEOUT, to_bytes(body, UPLOAD_LIMIT))
        .await
        .map_err(|_| ApiError::REQUEST_TIMEOUT)?
        .map_err(|_| ApiError::BODY_LIMIT_EXCEEDED)?;
    let size = body.len();
    let id = blocking(move || {
        webmail.upload(
            account,
            (&query.name, &query.content_type),
            (Vec::from(body), UPLOAD_LIMIT),
        )
    })
    .await?;
    reply(json!({ "id": id, "size": size }))
}

async fn save_draft(user: User, body: Body<ComposeRequest>) -> Reply {
    let composed = body.0.composed()?;
    let User {
        webmail, account, ..
    } = user;
    let id = blocking(move || webmail.save_draft(account, &composed)).await?;
    reply(json!({ "id": id }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LabelRequest {
    name: String,
}

async fn create_label(user: User, body: Body<LabelRequest>) -> Reply {
    let Body(request) = body;
    let User {
        webmail, account, ..
    } = user;
    let id = blocking(move || webmail.create_label(account, &request.name)).await?;
    reply(json!({ "id": id }))
}

async fn rename_label(user: User, Ids(label): Ids<i64>, body: Body<LabelRequest>) -> Reply {
    let Body(request) = body;
    let User {
        webmail, account, ..
    } = user;
    blocking(move || webmail.change_label(account, label, Some(&request.name))).await?;
    reply(json!({ "renamed": true }))
}

async fn delete_label(user: User, Ids(label): Ids<i64>) -> Reply {
    let User {
        webmail, account, ..
    } = user;
    blocking(move || webmail.change_label(account, label, None)).await?;
    reply(json!({ "deleted": true }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SenderRequest {
    address: String,
}

async fn add_label_sender(user: User, Ids(label): Ids<i64>, body: Body<SenderRequest>) -> Reply {
    let Body(request) = body;
    within(&request.address, MAX_ADDRESS_CHARACTERS)?;
    let User {
        webmail, account, ..
    } = user;
    let labelled =
        blocking(move || webmail.add_label_sender(account, (label, &request.address))).await?;
    reply(json!({ "labelled": labelled }))
}

async fn remove_label_sender(user: User, Ids(label): Ids<i64>, body: Body<SenderRequest>) -> Reply {
    let Body(request) = body;
    within(&request.address, MAX_ADDRESS_CHARACTERS)?;
    let User {
        webmail, account, ..
    } = user;
    blocking(move || webmail.remove_label_sender(account, (label, &request.address))).await?;
    reply(json!({ "removed": true }))
}

async fn label_on(user: User, Ids(ids): Ids<(i64, i64)>) -> Reply {
    set_label(user, ids, true).await
}

async fn label_off(user: User, Ids(ids): Ids<(i64, i64)>) -> Reply {
    set_label(user, ids, false).await
}

async fn set_label(user: User, ids: (i64, i64), on: bool) -> Reply {
    let User {
        webmail, account, ..
    } = user;
    blocking(move || webmail.set_label(account, ids, on)).await?;
    reply(json!({ "labeled": on }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_percent_encoded_for_the_header() {
        assert_eq!(encode_filename("report-1.pdf"), "report-1.pdf");
        assert_eq!(
            encode_filename("a b\"\r\n;ü.txt"),
            "a%20b%22%0D%0A%3B%C3%BC.txt"
        );
    }

    #[test]
    fn a_list_names_exactly_one_source() {
        let query = |folder, label, q: Option<&str>| ListQuery {
            folder,
            label,
            q: q.map(str::to_owned),
            unread: false,
            offset: 0,
            limit: None,
        };
        assert!(query(Some(1), None, None).source().is_ok());
        assert!(query(None, Some(1), None).source().is_ok());
        assert!(query(None, None, Some("x")).source().is_ok());
        assert!(query(None, None, None).source().is_err());
        assert!(query(Some(1), Some(1), None).source().is_err());
        let long = "x".repeat(MAX_SEARCH_CHARACTERS + 1);
        assert!(query(None, None, Some(&long)).source().is_err());
    }
}
