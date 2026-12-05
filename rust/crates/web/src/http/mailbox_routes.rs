//! Mailbox routes (01-FRONTEND section 2.2): list, details, create, password, notes and the
//! mail client settings. Deletion and restore arrive with the archive (7.10).

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use mailadmin_core::Secret;
use mailadmin_store::{Mailbox, RelayTest};
use serde::Deserialize;
use serde_json::{Value, json};

use super::error::ApiError;
use super::relay_routes::test_json;
use super::state::{Body, Dashboard, EmailPath, authorized, now, require_session, within};
use crate::mailboxes::{
    Creation, MailboxError, check_details, check_mailbox_password, check_request_id,
    mailbox_address, new_mailbox_address,
};
use crate::relay_desk::RelayDesk;
use crate::sign_in::Need;

const PASSWORD_WARNING: &str = "Existing IMAP sessions may remain active.";

/// The mailbox routes, below `/api`.
pub(crate) fn routes(dashboard: &Dashboard) -> Router<Dashboard> {
    Router::new()
        .route("/api/accounts", get(list))
        .route("/api/accounts/create", post(create))
        .route("/api/accounts/{email}", get(details))
        .route("/api/accounts/{email}/password", post(reset_password))
        .route("/api/accounts/{email}/metadata", patch(set_details))
        .route("/api/accounts/{email}/config", get(client_settings))
        .route("/api/accounts/{email}/two-step/reset", post(reset_two_step))
        .route(
            "/api/accounts/{email}/two-step/required",
            post(require_two_step),
        )
        .route_layer(from_fn_with_state(dashboard.clone(), require_session))
}

type Reply = Result<Response, ApiError>;

/// Runs blocking mailbox work on the blocking pool.
async fn blocking<T, Work>(work: Work) -> Result<T, ApiError>
where
    T: Send + 'static,
    Work: FnOnce() -> Result<T, MailboxError> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result.map_err(refusal),
        Err(_) => Err(ApiError::INTERNAL_ERROR),
    }
}

pub(crate) fn refusal(error: MailboxError) -> ApiError {
    let (status, code) = match error {
        MailboxError::InvalidAddress => (StatusCode::BAD_REQUEST, "invalid_address"),
        MailboxError::ReservedAddress => (StatusCode::BAD_REQUEST, "reserved_address"),
        MailboxError::InvalidPassword => (StatusCode::BAD_REQUEST, "invalid_mailbox_password"),
        MailboxError::InvalidRequestId => (StatusCode::BAD_REQUEST, "invalid_request_id"),
        MailboxError::InvalidText => (StatusCode::BAD_REQUEST, "invalid_text"),
        MailboxError::Exists => (StatusCode::CONFLICT, "account_conflict"),
        MailboxError::NotFound => (StatusCode::NOT_FOUND, "account_not_found"),
        MailboxError::RequestConflict => (StatusCode::CONFLICT, "request_id_conflict"),
        MailboxError::Internal => return ApiError::INTERNAL_ERROR,
    };
    ApiError::new(status, code)
}

/// A mailbox in the shape the UI reads, with whether mail from it is proved to arrive.
fn mailbox_json(mailbox: &Mailbox, (readiness, tests): &(&str, Vec<RelayTest>)) -> Value {
    let status = if mailbox.has_password && mailbox.status == "active" {
        "ready"
    } else {
        "reconciliation_required"
    };
    json!({
        "email": mailbox.address,
        "display_name": mailbox.display_name,
        "notes": mailbox.notes,
        "status": status,
        "created": mailbox.created,
        "updated": mailbox.updated,
        "credentials_present": mailbox.has_password,
        "storage_present": true,
        "outbound_readiness": readiness,
        "sender_tests": tests.iter().map(test_json).collect::<Vec<_>>(),
    })
}

/// Outbound readiness of a mailbox; a relay that cannot be read shows as `unverified`.
fn readiness_of(desk: &RelayDesk, address: &str) -> (&'static str, Vec<RelayTest>) {
    desk.readiness(address)
        .unwrap_or_else(|_| ("unverified", Vec::new()))
}

fn outcome_json(request_id: &str, warning: &str) -> Response {
    let body = json!({ "request_id": request_id, "state": "complete", "warning": warning });
    axum::Json(body).into_response()
}

async fn list(State(dashboard): State<Dashboard>, headers: HeaderMap) -> Reply {
    authorized(&dashboard, &headers, (Need::Session, false)).await?;
    let (mailboxes, desk) = (dashboard.mailboxes.clone(), dashboard.relay.clone());
    let body = blocking(move || {
        let listed = mailboxes.list()?;
        Ok(listed
            .iter()
            .map(|mailbox| mailbox_json(mailbox, &readiness_of(&desk, &mailbox.address)))
            .collect::<Vec<Value>>())
    })
    .await?;
    Ok(axum::Json(body).into_response())
}

async fn details(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    EmailPath(email): EmailPath,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Session, false)).await?;
    let address = mailbox_address(&email).map_err(refusal)?;
    let (mailboxes, desk) = (dashboard.mailboxes.clone(), dashboard.relay.clone());
    let body = blocking(move || {
        let mailbox = mailboxes.get(&address)?;
        let mut body = mailbox_json(&mailbox, &readiness_of(&desk, &mailbox.address));
        let revision = desk
            .view()
            .ok()
            .and_then(|view| view.saved)
            .map_or(0, |saved| saved.revision);
        let history = desk
            .history(&address, (1, 20))
            .map(|page| page.items)
            .unwrap_or_default();
        let two_step = mailboxes.two_step(&address)?;
        let required = mailboxes.two_step_required(&address)?;
        if let Some(fields) = body.as_object_mut() {
            fields.insert("two_step".into(), json!(two_step));
            fields.insert("two_step_required".into(), json!(required));
            fields.insert("current_relay_revision".into(), json!(revision));
            let history: Vec<Value> = history.iter().map(test_json).collect();
            fields.insert("sender_history".into(), json!(history));
        }
        Ok(body)
    })
    .await?;
    Ok(axum::Json(body).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRequest {
    request_id: String,
    email: String,
    password: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    notes: String,
    /// Create on a `pending` domain (DNS not checked yet), 01-FRONTEND section 6.3.
    #[serde(default)]
    allow_pending_domain: bool,
}

impl CreateRequest {
    fn creation(self) -> Result<Creation, ApiError> {
        for (text, limit) in [
            (&self.request_id, 36),
            (&self.email, 256),
            (&self.password, 72),
            (&self.display_name, 256),
            (&self.notes, 2048),
        ] {
            within(text, limit)?;
        }
        let address = new_mailbox_address(&self.email).map_err(refusal)?;
        check_request_id(&self.request_id).map_err(refusal)?;
        check_details(&self.display_name, &self.notes).map_err(refusal)?;
        Ok(Creation {
            request_id: self.request_id,
            address,
            password: Secret::new(self.password),
            display_name: self.display_name,
            notes: self.notes,
        })
    }
}

async fn create(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    body: Body<CreateRequest>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Session, true)).await?;
    let allow_pending = body.0.allow_pending_domain;
    let creation = body.0.creation()?;
    let (domains, name) = (
        dashboard.domains.clone(),
        creation.address.domain().to_owned(),
    );
    let domain = tokio::task::spawn_blocking(move || domains.get(&name))
        .await
        .map_err(|_| ApiError::INTERNAL_ERROR)?;
    match domain {
        // The primary is always served here; its DNS state never blocks its own mailboxes.
        Ok(domain) if domain.state == "pending" && !domain.primary && !allow_pending => {
            return Err(ApiError::new(StatusCode::CONFLICT, "domain_not_active"));
        }
        Ok(_) => {}
        Err(_) => return Err(refusal(MailboxError::InvalidAddress)),
    }
    let request_id = creation.request_id.clone();
    let mailboxes = dashboard.mailboxes.clone();
    blocking(move || mailboxes.create(&creation, now())).await?;
    Ok(outcome_json(&request_id, ""))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordRequest {
    request_id: String,
    password: String,
}

async fn reset_password(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    EmailPath(email): EmailPath,
    body: Body<PasswordRequest>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let Body(request) = body;
    within(&request.request_id, 36)?;
    within(&request.password, 72)?;
    let address = mailbox_address(&email).map_err(refusal)?;
    check_request_id(&request.request_id).map_err(refusal)?;
    check_mailbox_password(&request.password).map_err(refusal)?;
    let (request_id, password) = (request.request_id, Secret::new(request.password));
    let mailboxes = dashboard.mailboxes.clone();
    let id = request_id.clone();
    blocking(move || mailboxes.reset_password((&id, &address), &password, now())).await?;
    Ok(outcome_json(&request_id, PASSWORD_WARNING))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

/// The owner turns a mailbox's two-step sign-in off, for a user who lost the authenticator
/// (D-261); confirmed with the master password, as a password reset is.
async fn reset_two_step(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    EmailPath(email): EmailPath,
    _: Body<Empty>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let address = mailbox_address(&email).map_err(refusal)?;
    let mailboxes = dashboard.mailboxes.clone();
    let was_on = blocking(move || mailboxes.reset_two_step(&address)).await?;
    Ok(axum::Json(json!({ "two_step": false, "was_on": was_on })).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequiredRequest {
    required: bool,
}

/// The owner requires two-step sign-in for a mailbox, or stops requiring it (D-264).
async fn require_two_step(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    EmailPath(email): EmailPath,
    body: Body<RequiredRequest>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let required = body.0.required;
    let address = mailbox_address(&email).map_err(refusal)?;
    let mailboxes = dashboard.mailboxes.clone();
    blocking(move || mailboxes.require_two_step(&address, required)).await?;
    Ok(axum::Json(json!({ "two_step_required": required })).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DetailsRequest {
    display_name: String,
    notes: String,
}

async fn set_details(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    EmailPath(email): EmailPath,
    body: Body<DetailsRequest>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let Body(request) = body;
    within(&request.display_name, 256)?;
    within(&request.notes, 2048)?;
    let address = mailbox_address(&email).map_err(refusal)?;
    check_details(&request.display_name, &request.notes).map_err(refusal)?;
    let reply = json!({
        "email": address.as_str(),
        "display_name": request.display_name,
        "notes": request.notes,
    });
    let mailboxes = dashboard.mailboxes.clone();
    let details = (request.display_name, request.notes);
    blocking(move || mailboxes.set_details(&address, (&details.0, &details.1), now())).await?;
    Ok(axum::Json(reply).into_response())
}

async fn client_settings(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    EmailPath(email): EmailPath,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Session, false)).await?;
    let address = mailbox_address(&email).map_err(refusal)?;
    let mailboxes = dashboard.mailboxes.clone();
    let mailbox = blocking(move || mailboxes.get(&address)).await?;
    let host = dashboard.hostname.as_str();
    let body = json!({
        "incoming": {
            "host": host, "port": 993, "security": "TLS", "username": mailbox.address,
            "password": "Use your known account password or reset it; hashes cannot be recovered.",
        },
        "outgoing": {
            "host": host, "port": 587, "security": "STARTTLS", "username": mailbox.address,
            "password": "Use the same mailbox password as IMAP.",
        },
    });
    Ok(axum::Json(body).into_response())
}
