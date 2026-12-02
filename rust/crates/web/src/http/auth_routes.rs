//! Sign-in and security routes (01-FRONTEND section 2.2), as `backend/routes_auth.py` had them.

use axum::Router;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use mailadmin_core::Secret;
use serde::Deserialize;
use serde_json::{Value, json};

use super::error::ApiError;
use super::relay_routes::refusal as relay_refusal;
use super::server::ClientAddress;
use super::state::{
    Body, Dashboard, authorized, blocking, clearing_cookie, now, peer, require_session,
    with_cookie, within,
};
use crate::TotpOffer;
use crate::sign_in::{
    Credentials, EmailStatus, FactorAttempt, FactorKind, GRANT_SECONDS, Need, Setup,
};

/// The sign-in and security routes, below `/api`.
pub(crate) fn routes(dashboard: &Dashboard) -> Router<Dashboard> {
    let public = Router::new()
        .route("/api/status", get(status))
        .route("/api/setup", post(setup))
        .route("/api/login", post(login))
        .route("/api/2fa/verify", post(verify_login))
        // Its re-authentication purpose checks the session itself.
        .route("/api/2fa/send-otp", post(send_code));
    let protected = Router::new()
        .route("/api/session", get(session))
        .route("/api/logout", post(logout))
        .route("/api/security/confirm", post(confirm))
        .route("/api/security/reauth", post(reauth))
        .route("/api/security/reauth/verify", post(verify_reauth))
        .route("/api/security/password", post(change_password))
        .route("/api/security/recovery-codes", post(recovery_codes))
        .route("/api/security/totp", post(replace_totp))
        .route(
            "/api/security/email-authentication",
            get(email_status).put(save_email),
        )
        .route_layer(from_fn_with_state(dashboard.clone(), require_session));
    public.merge(protected)
}

type Client = Option<Extension<ClientAddress>>;
type Reply = Result<Response, ApiError>;

fn client_peer(client: &Client) -> Result<String, ApiError> {
    peer(client.as_ref().map(|Extension(client)| client))
}

fn reply(body: Value) -> Reply {
    Ok(axum::Json(body).into_response())
}

async fn status() -> Reply {
    reply(json!({ "status": "ok" }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupRequest {
    token: String,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    code: Option<String>,
}

async fn setup(
    State(dashboard): State<Dashboard>,
    client: Client,
    body: Body<SetupRequest>,
) -> Reply {
    let Body(request) = body;
    within(&request.token, 128)?;
    let setup = Setup {
        token: Secret::new(request.token),
        peer: client_peer(&client)?,
    };
    let auth = dashboard.auth;
    match (request.password, request.code) {
        (None, None) => {
            let offer = blocking(move || auth.begin_setup(&setup, now())).await?;
            reply(offer_json(&offer))
        }
        (Some(password), Some(code)) => {
            within(&password, 1024)?;
            within(&code, 6)?;
            let (password, code) = (Secret::new(password), Secret::new(code));
            let codes =
                blocking(move || auth.finish_setup(&setup, (&password, &code), now())).await?;
            reply(json!({ "recovery_codes": exposed(&codes), "initialized": true }))
        }
        _ => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_setup_request",
        )),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoginRequest {
    email: String,
    password: String,
}

impl LoginRequest {
    fn credentials(self, client: &Client) -> Result<Credentials, ApiError> {
        within(&self.email, 256)?;
        within(&self.password, 1024)?;
        Ok(Credentials {
            email: self.email,
            password: Secret::new(self.password),
            peer: client_peer(client)?,
        })
    }
}

async fn login(
    State(dashboard): State<Dashboard>,
    client: Client,
    body: Body<LoginRequest>,
) -> Reply {
    let credentials = body.0.credentials(&client)?;
    let auth = dashboard.auth;
    let (challenge, available) = blocking(move || {
        let challenge = auth.login(&credentials, now())?;
        Ok((challenge, auth.email_available()))
    })
    .await?;
    reply(json!({ "challenge": challenge.expose(), "email_otp_available": available }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FactorRequest {
    challenge: String,
    factor: FactorName,
    code: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum FactorName {
    Totp,
    Email,
    Recovery,
}

impl FactorRequest {
    fn attempt(self, client: &Client) -> Result<FactorAttempt, ApiError> {
        within(&self.challenge, 128)?;
        within(&self.code, 128)?;
        let kind = match self.factor {
            FactorName::Totp => FactorKind::Totp,
            FactorName::Email => FactorKind::Email,
            FactorName::Recovery => FactorKind::Recovery,
        };
        Ok(FactorAttempt {
            challenge: Secret::new(self.challenge),
            kind,
            code: Secret::new(self.code),
            peer: client_peer(client)?,
        })
    }
}

async fn verify_login(
    State(dashboard): State<Dashboard>,
    client: Client,
    body: Body<FactorRequest>,
) -> Reply {
    let attempt = body.0.attempt(&client)?;
    let auth = dashboard.auth.clone();
    let token = blocking(move || auth.verify_login(&attempt, now())).await?;
    let csrf = dashboard.auth.csrf_token(&token);
    Ok(with_cookie(
        json!({ "authenticated": true, "csrf": csrf }),
        &token,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeRequest {
    challenge: String,
    purpose: CodePurpose,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum CodePurpose {
    Login,
    Reauth,
}

async fn send_code(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    client: Client,
    body: Body<CodeRequest>,
) -> Reply {
    let Body(request) = body;
    within(&request.challenge, 128)?;
    let peer = client_peer(&client)?;
    let session = match request.purpose {
        CodePurpose::Login => None,
        CodePurpose::Reauth => Some(authorized(&dashboard, &headers, (Need::Session, true)).await?),
    };
    let challenge = Secret::new(request.challenge);
    // The budget first: a refused send must leave the code already delivered usable.
    let desk = dashboard.relay.clone();
    let budget_peer = peer.clone();
    tokio::task::spawn_blocking(move || desk.reserve_send(&budget_peer, now()))
        .await
        .map_err(|_| ApiError::INTERNAL_ERROR)?
        .map_err(relay_refusal)?;
    let (auth, issued_for) = (dashboard.auth.clone(), challenge.clone());
    let code =
        blocking(move || auth.issue_email_code(&issued_for, session.as_ref(), now())).await?;
    if let Err(error) = dashboard.relay.send_code(&code, now()).await {
        let auth = dashboard.auth.clone();
        blocking(move || auth.void_email_code(&challenge)).await?;
        return Err(relay_refusal(error));
    }
    reply(json!({ "state": "sent", "expires_in": "300", "resend_after": "60" }))
}

async fn session(State(dashboard): State<Dashboard>, headers: HeaderMap) -> Reply {
    let token = authorized(&dashboard, &headers, (Need::Session, false)).await?;
    let csrf = dashboard.auth.csrf_token(&token);
    reply(json!({ "authenticated": true, "csrf": csrf }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

async fn logout(State(dashboard): State<Dashboard>, headers: HeaderMap, _: Body<Empty>) -> Reply {
    let token = authorized(&dashboard, &headers, (Need::Session, true)).await?;
    let auth = dashboard.auth;
    blocking(move || auth.logout(&token, now())).await?;
    Ok(clearing_cookie(json!({ "revoked": true })))
}

async fn confirm(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    client: Client,
    body: Body<LoginRequest>,
) -> Reply {
    let token = authorized(&dashboard, &headers, (Need::Session, true)).await?;
    let credentials = body.0.credentials(&client)?;
    let auth = dashboard.auth;
    blocking(move || auth.confirm(&credentials, &token, now())).await?;
    reply(json!({ "grant_seconds": GRANT_SECONDS }))
}

async fn reauth(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    client: Client,
    body: Body<LoginRequest>,
) -> Reply {
    let token = authorized(&dashboard, &headers, (Need::Session, true)).await?;
    let credentials = body.0.credentials(&client)?;
    let auth = dashboard.auth;
    let (challenge, available) = blocking(move || {
        let challenge = auth.reauth(&credentials, &token, now())?;
        Ok((challenge, auth.email_available()))
    })
    .await?;
    reply(json!({ "challenge": challenge.expose(), "email_otp_available": available }))
}

async fn verify_reauth(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    client: Client,
    body: Body<FactorRequest>,
) -> Reply {
    let token = authorized(&dashboard, &headers, (Need::Session, true)).await?;
    let attempt = body.0.attempt(&client)?;
    let auth = dashboard.auth;
    blocking(move || auth.verify_reauth(&attempt, &token, now())).await?;
    reply(json!({ "grant_seconds": GRANT_SECONDS }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordRequest {
    password: String,
}

async fn change_password(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    body: Body<PasswordRequest>,
) -> Reply {
    let token = authorized(&dashboard, &headers, (Need::Recent, true)).await?;
    within(&body.0.password, 1024)?;
    let (auth, password) = (dashboard.auth, Secret::new(body.0.password));
    blocking(move || auth.change_password(&token, &password, now())).await?;
    Ok(clearing_cookie(json!({ "revoked": true })))
}

async fn recovery_codes(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    _: Body<Empty>,
) -> Reply {
    let token = authorized(&dashboard, &headers, (Need::Recent, true)).await?;
    let auth = dashboard.auth;
    let codes = blocking(move || auth.renew_recovery_codes(&token, now())).await?;
    Ok(clearing_cookie(
        json!({ "recovery_codes": exposed(&codes), "revoked": true }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TotpRequest {
    #[serde(default)]
    code: Option<String>,
}

async fn replace_totp(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    client: Client,
    body: Body<TotpRequest>,
) -> Reply {
    let token = authorized(&dashboard, &headers, (Need::Recent, true)).await?;
    let auth = dashboard.auth;
    let Some(code) = body.0.code else {
        let offer = blocking(move || auth.begin_totp(&token, now())).await?;
        return reply(offer_json(&offer));
    };
    within(&code, 6)?;
    let (code, peer) = (Secret::new(code), client_peer(&client)?);
    let codes = blocking(move || auth.confirm_totp(&token, (&code, &peer), now())).await?;
    Ok(clearing_cookie(
        json!({ "recovery_codes": exposed(&codes), "revoked": true }),
    ))
}

async fn email_status(State(dashboard): State<Dashboard>) -> Reply {
    let auth = dashboard.auth.clone();
    let status = blocking(move || auth.email_status()).await?;
    reply(email_json(&dashboard, status))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmailRequest {
    enabled: bool,
}

async fn save_email(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    body: Body<EmailRequest>,
) -> Reply {
    let token = authorized(&dashboard, &headers, (Need::Recent, true)).await?;
    let (auth, enabled) = (dashboard.auth.clone(), body.0.enabled);
    let status = blocking(move || auth.set_email_codes(&token, enabled, now())).await?;
    reply(email_json(&dashboard, status))
}

fn email_json(dashboard: &Dashboard, status: EmailStatus) -> Value {
    json!({
        "enabled": status.enabled,
        "delivery_verified": status.delivery_verified,
        "available": status.available(),
        "sender": dashboard.relay.code_sender(),
        "recipient": dashboard.auth.owner(),
    })
}

fn offer_json(offer: &TotpOffer) -> Value {
    json!({ "secret": offer.secret, "uri": offer.uri, "qr": offer.qr })
}

fn exposed(codes: &[Secret<String>]) -> Vec<&str> {
    codes.iter().map(|code| code.expose().as_str()).collect()
}
