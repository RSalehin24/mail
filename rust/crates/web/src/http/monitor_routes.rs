//! Host routes (00-INVENTORY 1.5): `GET /api/telemetry` and `GET /api/diagnostics`, both
//! session-guarded and both answering 200 even when a part cannot be read.

use axum::Router;
use axum::extract::State;
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::json;

use super::error::ApiError;
use super::state::{Dashboard, now, require_session};

/// The host routes, below `/api`.
pub(crate) fn routes(dashboard: &Dashboard) -> Router<Dashboard> {
    Router::new()
        .route("/api/telemetry", get(telemetry))
        .route("/api/diagnostics", get(diagnostics))
        .route_layer(from_fn_with_state(dashboard.clone(), require_session))
}

async fn telemetry(State(dashboard): State<Dashboard>) -> Result<Response, ApiError> {
    let monitor = dashboard.monitor.clone();
    let summary = tokio::task::spawn_blocking(move || monitor.summary(now()))
        .await
        .map_err(|_| ApiError::INTERNAL_ERROR)?;
    Ok(axum::Json(json!({ "protocol": 1, "summary": summary })).into_response())
}

async fn diagnostics(State(dashboard): State<Dashboard>) -> Result<Response, ApiError> {
    let monitor = dashboard.monitor.clone();
    let report = tokio::task::spawn_blocking(move || monitor.diagnostics(now()))
        .await
        .map_err(|_| ApiError::INTERNAL_ERROR)?;
    Ok(axum::Json(report).into_response())
}
