//! Forwarding routes (01-FRONTEND section 2.2), with the listing shape the UI reads. Native
//! forwarding (D-200) means every rule is shown connected and verified.

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use mailadmin_core::Address;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::error::ApiError;
use super::state::{Body, Dashboard, authorized, now, require_session, within};
use crate::forwarding::{ForwardingError, Listing, destination};
use crate::mailboxes::mailbox_address;
use crate::sign_in::Need;

/// The forwarding routes, below `/api`; every one needs a session.
pub(crate) fn routes(dashboard: &Dashboard) -> Router<Dashboard> {
    Router::new()
        .route("/api/forwarding", get(listing).put(save))
        .route("/api/forwarding/remove", post(remove))
        .route("/api/forwarding/retry", post(retry))
        .route("/api/forwarding/verify", post(verify))
        .route("/api/forwarding/verify-local", post(verify_local))
        .route_layer(from_fn_with_state(dashboard.clone(), require_session))
}

type Reply = Result<Response, ApiError>;

fn refusal(error: ForwardingError) -> ApiError {
    let (status, code) = match error {
        ForwardingError::InvalidAddress => (StatusCode::BAD_REQUEST, "invalid_address"),
        ForwardingError::InvalidDestination => {
            (StatusCode::BAD_REQUEST, "invalid_forwarding_destination")
        }
        ForwardingError::NotExternal => (
            StatusCode::BAD_REQUEST,
            "forwarding_requires_external_destination",
        ),
        ForwardingError::AccountNotFound => (StatusCode::NOT_FOUND, "account_not_found"),
        ForwardingError::Changed => (StatusCode::CONFLICT, "forwarding_settings_changed"),
        ForwardingError::RuleMissing => (StatusCode::NOT_FOUND, "forwarding_rule_missing"),
        ForwardingError::RuleDisabled => (StatusCode::CONFLICT, "forwarding_rule_disabled"),
        ForwardingError::Internal => return ApiError::INTERNAL_ERROR,
    };
    ApiError::new(status, code)
}

/// Runs blocking forwarding work, then answers with the listing.
async fn then_list<Work>(dashboard: &Dashboard, work: Work) -> Reply
where
    Work:
        FnOnce(&crate::forwarding::ForwardingDesk) -> Result<(), ForwardingError> + Send + 'static,
{
    let desk = dashboard.forwarding.clone();
    let listing = tokio::task::spawn_blocking(move || {
        work(&desk)?;
        desk.listing()
    })
    .await
    .map_err(|_| ApiError::INTERNAL_ERROR)?
    .map_err(refusal)?;
    Ok(axum::Json(listing_json(&listing)).into_response())
}

fn listing_json(listing: &Listing) -> Value {
    let rules: Vec<Value> = listing
        .rules
        .iter()
        .map(|rule| {
            json!({
                "email": rule.address,
                "destination": rule.destination,
                "enabled": rule.enabled,
                "keep_local": true,
                "pending": rule.pending,
                "attention": rule.attention,
                "updated": rule.updated,
                "destination_verified": true,
                "local_delivery_verified": true,
                "synchronized": true,
                "verification_state": "verified",
                "last_result": Value::Null,
            })
        })
        .collect();
    let mailboxes: Map<String, Value> = listing
        .mailboxes
        .iter()
        .map(|address| (address.clone(), json!({ "local_delivery_verified": true })))
        .collect();
    json!({
        "connection": {
            "configured": true,
            "state": "connected",
            "observed_at": now(),
            "mailboxes": mailboxes,
            "connected_mailboxes": listing.mailboxes,
        },
        "revision": listing.revision,
        "rules": rules,
        "mode": "transparent",
        "keep_local": true,
    })
}

fn address_of(email: &str) -> Result<Address, ApiError> {
    within(email, 256)?;
    mailbox_address(email).map_err(|_| refusal(ForwardingError::InvalidAddress))
}

fn revision_of(revision: i64) -> Result<i64, ApiError> {
    if revision < 0 {
        Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "forwarding_revision_required",
        ))
    } else {
        Ok(revision)
    }
}

async fn listing(State(dashboard): State<Dashboard>) -> Reply {
    then_list(&dashboard, |_| Ok(())).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveRequest {
    email: String,
    destination: String,
    enabled: bool,
    revision: i64,
}

async fn save(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    body: Body<SaveRequest>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let Body(request) = body;
    let address = address_of(&request.email)?;
    within(&request.destination, 254)?;
    let target = destination(&request.destination).map_err(refusal)?;
    let revision = revision_of(request.revision)?;
    let enabled = request.enabled;
    then_list(&dashboard, move |desk| {
        desk.save((&address, &target), (enabled, revision), now())
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveRequest {
    email: String,
    revision: i64,
}

async fn remove(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    body: Body<RemoveRequest>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let address = address_of(&body.0.email)?;
    let revision = revision_of(body.0.revision)?;
    then_list(&dashboard, move |desk| {
        desk.remove(&address, revision, now())
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetryRequest {
    email: String,
    acknowledged: bool,
}

async fn retry(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    body: Body<RetryRequest>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let address = address_of(&body.0.email)?;
    if !body.0.acknowledged {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "forwarding_retry_acknowledgment_required",
        ));
    }
    then_list(&dashboard, move |desk| desk.retry(&address, now())).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddressRequest {
    email: String,
}

async fn verify(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    body: Body<AddressRequest>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let address = address_of(&body.0.email)?;
    then_list(&dashboard, move |desk| desk.verify(&address)).await
}

async fn verify_local(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    body: Body<AddressRequest>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let address = address_of(&body.0.email)?;
    then_list(&dashboard, move |desk| desk.verify_local(&address)).await
}
