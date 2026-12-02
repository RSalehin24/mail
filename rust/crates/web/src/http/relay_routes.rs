//! Relay routes (01-FRONTEND section 2.2), as `backend/routes_relay.py` had them: settings,
//! quota, connection and delivery tests, receipt confirmation, history and mailbox tests.

use axum::Router;
use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use mailadmin_core::{Address, Secret};
use mailadmin_store::RelayTest;
use serde::Deserialize;
use serde_json::{Value, json};

use super::error::ApiError;
use super::mailbox_routes::refusal as mailbox_refusal;
use super::server::ClientAddress;
use super::state::{Body, Dashboard, EmailPath, authorized, now, peer, require_session};
use crate::mailboxes::mailbox_address;
use crate::relay_desk::{DeskError, RELAY_HOST, RelayInput, RelayView, TestReport};
use crate::sign_in::Need;

const MASK: &str = "••••••••";
const PAGE_SIZES: [i64; 4] = [5, 10, 20, 50];

/// The relay routes, below `/api`; every one needs a session.
pub(crate) fn routes(dashboard: &Dashboard) -> Router<Dashboard> {
    Router::new()
        .route("/api/settings/relay", get(settings).post(save))
        .route("/api/settings/relay/quota", get(quota))
        .route("/api/settings/relay/test", post(test))
        .route("/api/relay-tests", get(history))
        .route("/api/relay-tests/{id}/confirm", post(confirm))
        .route("/api/accounts/{email}/test-sender", post(test_sender))
        .route_layer(from_fn_with_state(dashboard.clone(), require_session))
}

type Reply = Result<Response, ApiError>;

pub(crate) fn refusal(error: DeskError) -> ApiError {
    let (status, code) = match error {
        DeskError::InvalidEndpoint => (StatusCode::BAD_REQUEST, "invalid_relay_endpoint"),
        DeskError::InvalidTlsMode => (StatusCode::BAD_REQUEST, "invalid_relay_tls_mode"),
        DeskError::StartTlsRequired => {
            (StatusCode::BAD_REQUEST, "submission_requires_starttls_587")
        }
        DeskError::UsernameRequired => (StatusCode::BAD_REQUEST, "relay_username_required"),
        DeskError::CredentialRequired => (StatusCode::BAD_REQUEST, "relay_credential_required"),
        DeskError::InvalidText => (StatusCode::BAD_REQUEST, "invalid_text"),
        DeskError::NotConfigured => (StatusCode::CONFLICT, "relay_not_configured"),
        DeskError::NotConfirmable => (StatusCode::CONFLICT, "relay_test_not_confirmable"),
        DeskError::RateLimited(seconds) => {
            let wait = u64::try_from(seconds).unwrap_or(1);
            return ApiError::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited").retry_after(wait);
        }
        DeskError::QuotaUnavailable => (StatusCode::BAD_GATEWAY, "quota_unavailable"),
        DeskError::DeliveryFailed => (StatusCode::SERVICE_UNAVAILABLE, "email_delivery_failed"),
        DeskError::Internal => return ApiError::INTERNAL_ERROR,
    };
    ApiError::new(status, code)
}

/// Runs blocking relay work on the blocking pool.
async fn blocking<T, Work>(work: Work) -> Result<T, ApiError>
where
    T: Send + 'static,
    Work: FnOnce() -> Result<T, DeskError> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result.map_err(refusal),
        Err(_) => Err(ApiError::INTERNAL_ERROR),
    }
}

/// A test as the old dashboard listed it (flags as 0 and 1).
pub(crate) fn test_json(test: &RelayTest) -> Value {
    json!({
        "id": test.id,
        "revision": test.revision,
        "sender": test.sender,
        "recipient": test.recipient,
        "connection_ok": i64::from(test.connection_ok),
        "accepted": i64::from(test.accepted),
        "confirmed": i64::from(test.confirmed),
        "created": test.created,
    })
}

fn view_json(view: &RelayView) -> Value {
    let Some(saved) = &view.saved else {
        return json!({
            "configured": false, "host": RELAY_HOST, "port": 587, "otp_ready": false,
            "username": "", "credential": "", "revision": 0, "tests": [],
        });
    };
    let tests: Vec<Value> = view.tests.iter().map(test_json).collect();
    json!({
        "configured": true,
        "host": saved.host,
        "port": saved.port,
        "username": saved.username,
        "credential": MASK,
        "api_key": MASK,
        "revision": saved.revision,
        "otp_ready": view.codes_ready,
        "tests": tests,
    })
}

fn report_json(report: &TestReport) -> Value {
    json!({
        "test_id": report.id,
        "revision": report.revision,
        "connection_ok": report.connection_ok,
        "smtp_accepted": report.accepted,
        "delivery_confirmed": false,
        "recipient": report.recipient,
        "sender": report.sender,
    })
}

async fn current_view(dashboard: &Dashboard) -> Reply {
    let desk = dashboard.relay.clone();
    let view = blocking(move || desk.view()).await?;
    Ok(axum::Json(view_json(&view)).into_response())
}

async fn settings(State(dashboard): State<Dashboard>) -> Reply {
    current_view(&dashboard).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveRequest {
    host: String,
    port: u16,
    tls_mode: String,
    username: String,
    #[serde(default)]
    credential: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
}

async fn save(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    body: Body<SaveRequest>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Recent, true)).await?;
    let Body(request) = body;
    let input = RelayInput {
        host: request.host,
        port: request.port,
        tls_mode: request.tls_mode,
        username: request.username,
        credential: request.credential.map(Secret::new),
        api_key: request.api_key.map(Secret::new),
    };
    let desk = dashboard.relay.clone();
    blocking(move || desk.save(&input, now())).await?;
    current_view(&dashboard).await
}

async fn quota(State(dashboard): State<Dashboard>) -> Reply {
    let body = match dashboard.relay.quota().await.map_err(refusal)? {
        None => json!({ "state": "not_configured", "plans": [] }),
        Some(plans) => {
            let plans: Vec<Value> = plans
                .iter()
                .map(|plan| {
                    json!({
                        "plan": plan.plan, "credits": plan.credits,
                        "credits_type": plan.credits_type,
                    })
                })
                .collect();
            json!({ "state": "observed", "plans": plans })
        }
    };
    Ok(axum::Json(body).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TestRequest {
    mode: TestMode,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum TestMode {
    Connection,
    Delivery,
}

async fn test(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    client: Option<Extension<ClientAddress>>,
    body: Body<TestRequest>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Recent, true)).await?;
    let peer = peer(client.as_ref().map(|Extension(client)| client))?;
    let sender =
        Address::parse(dashboard.relay.code_sender()).map_err(|_| ApiError::INTERNAL_ERROR)?;
    let deliver = body.0.mode == TestMode::Delivery;
    let report = dashboard
        .relay
        .test((&sender, deliver), &peer, now())
        .await
        .map_err(refusal)?;
    Ok(axum::Json(report_json(&report)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

async fn confirm(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
    _: Body<Empty>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let desk = dashboard.relay.clone();
    blocking(move || desk.confirm(&id, now())).await?;
    Ok(axum::Json(json!({ "delivery_confirmed": true })).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryQuery {
    sender: String,
    #[serde(default)]
    page: Option<i64>,
    #[serde(default)]
    page_size: Option<i64>,
}

async fn history(
    State(dashboard): State<Dashboard>,
    query: Result<Query<HistoryQuery>, axum::extract::rejection::QueryRejection>,
) -> Reply {
    let invalid = || ApiError::new(StatusCode::BAD_REQUEST, "invalid_pagination");
    let Query(query) = query.map_err(|_| invalid())?;
    let (page, size) = (query.page.unwrap_or(1), query.page_size.unwrap_or(10));
    if page < 1 || !PAGE_SIZES.contains(&size) {
        return Err(invalid());
    }
    let sender = mailbox_address(&query.sender)
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_address"))?;
    let desk = dashboard.relay.clone();
    let found = blocking(move || desk.history(&sender, (page, size))).await?;
    let items: Vec<Value> = found.items.iter().map(test_json).collect();
    let body = json!({ "items": items, "total": found.total, "page": found.page });
    Ok(axum::Json(body).into_response())
}

async fn test_sender(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    client: Option<Extension<ClientAddress>>,
    EmailPath(email): EmailPath,
    _: Body<Empty>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let peer = peer(client.as_ref().map(|Extension(client)| client))?;
    let address = mailbox_address(&email)
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_address"))?;
    let (mailboxes, lookup) = (dashboard.mailboxes.clone(), address.clone());
    match tokio::task::spawn_blocking(move || mailboxes.get(&lookup)).await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => return Err(mailbox_refusal(error)),
        Err(_) => return Err(ApiError::INTERNAL_ERROR),
    }
    let report = dashboard
        .relay
        .test((&address, true), &peer, now())
        .await
        .map_err(refusal)?;
    Ok(axum::Json(report_json(&report)).into_response())
}
