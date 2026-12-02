//! Domain routes (01-FRONTEND section 6.3, 04-DOMAINS section 7).

use axum::Router;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use super::error::ApiError;
use super::state::{Body, Dashboard, authorized, now, require_session, within};
use crate::domains::{DomainError, RESERVED_LABELS, domain_json};
use crate::sign_in::Need;

/// The domain routes, below `/api`; every one needs a session.
pub(crate) fn routes(dashboard: &Dashboard) -> Router<Dashboard> {
    Router::new()
        .route("/api/domains", get(list).post(add))
        .route("/api/domains/{name}", axum::routing::delete(remove))
        .route("/api/domains/{name}/check", post(check))
        .route_layer(from_fn_with_state(dashboard.clone(), require_session))
}

type Reply = Result<Response, ApiError>;

pub(crate) fn refusal(error: DomainError) -> ApiError {
    let (status, code) = match error {
        DomainError::Invalid => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_domain"),
        DomainError::Reserved => (StatusCode::FORBIDDEN, "reserved_domain"),
        DomainError::Exists => (StatusCode::CONFLICT, "domain_already_exists"),
        DomainError::NotFound => (StatusCode::NOT_FOUND, "domain_not_found"),
        DomainError::Primary => (StatusCode::FORBIDDEN, "domain_primary"),
        DomainError::InUse => (StatusCode::CONFLICT, "domain_in_use"),
        DomainError::RateLimited => {
            return ApiError::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited").retry_after(5);
        }
        DomainError::Internal => return ApiError::INTERNAL_ERROR,
    };
    ApiError::new(status, code)
}

/// A domain name from the path; one that cannot be decoded is simply not found.
struct DomainPath(String);

impl<S: Send + Sync> FromRequestParts<S> for DomainPath {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Path::<String>::from_request_parts(parts, state)
            .await
            .map(|Path(name)| Self(name.to_ascii_lowercase()))
            .map_err(|_| refusal(DomainError::NotFound))
    }
}

async fn blocking<T, Work>(work: Work) -> Result<T, ApiError>
where
    T: Send + 'static,
    Work: FnOnce() -> Result<T, DomainError> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result.map_err(refusal),
        Err(_) => Err(ApiError::INTERNAL_ERROR),
    }
}

async fn list(State(dashboard): State<Dashboard>) -> Reply {
    let desk = dashboard.domains.clone();
    let domains = blocking(move || desk.list()).await?;
    let body = json!({
        "primary": dashboard.domains.primary(),
        "reserved_labels": RESERVED_LABELS,
        "domains": domains.iter().map(domain_json).collect::<Vec<Value>>(),
    });
    Ok(axum::Json(body).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddRequest {
    name: String,
}

async fn add(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    body: Body<AddRequest>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    within(&body.0.name, 253)?;
    let (desk, name) = (dashboard.domains.clone(), body.0.name);
    let added = blocking(move || desk.add(&name, now())).await?;
    // The first check runs in the background; the reply is the new `pending` row.
    let (desk, name) = (dashboard.domains.clone(), added.name.clone());
    tokio::spawn(async move {
        if let Err(error) = desk.refresh(&name, now()).await {
            tracing::warn!(component = "domains", domain = %name, %error, "first check failed");
        }
    });
    Ok(axum::Json(domain_json(&added)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

async fn check(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    DomainPath(name): DomainPath,
    _: Body<Empty>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Session, true)).await?;
    let checked = dashboard
        .domains
        .check(&name, now())
        .await
        .map_err(refusal)?;
    Ok(axum::Json(domain_json(&checked)).into_response())
}

async fn remove(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    DomainPath(name): DomainPath,
    _: Body<Empty>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Recent, true)).await?;
    let desk = dashboard.domains.clone();
    blocking(move || desk.remove(&name, now())).await?;
    Ok(axum::Json(json!({ "removed": true })).into_response())
}
