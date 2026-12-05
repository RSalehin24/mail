//! Routing order (01-FRONTEND section 7.2): API routes, then the UI's files and client routes.

use std::sync::Arc;

use axum::Router;
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};

use super::assets::fallback;
use super::boundary::{Boundary, guard};
use super::error::ApiError;
use super::state::Dashboard;
use super::{
    auth_routes, backup_routes, domain_routes, forwarding_routes, mailbox_routes, monitor_routes,
    recovery_routes, relay_routes, site_setup_routes, webmail_routes,
};

/// The whole dashboard: every request passes `boundary` first.
pub fn router(boundary: Arc<Boundary>, dashboard: Dashboard) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .merge(auth_routes::routes(&dashboard))
        .merge(mailbox_routes::routes(&dashboard))
        .merge(relay_routes::routes(&dashboard))
        .merge(forwarding_routes::routes(&dashboard))
        .merge(domain_routes::routes(&dashboard))
        .merge(monitor_routes::routes(&dashboard))
        .merge(recovery_routes::routes(&dashboard))
        .merge(backup_routes::routes(&dashboard))
        .merge(site_setup_routes::routes(&dashboard))
        .merge(webmail_routes::routes())
        .route("/api", any(api_not_found))
        // `{*rest}` needs at least one character, so the bare prefix is named too.
        .route("/api/", any(api_not_found))
        .route("/api/{*rest}", any(api_not_found))
        .method_not_allowed_fallback(method_not_allowed)
        .fallback(fallback)
        .with_state(dashboard)
        .layer(from_fn_with_state(boundary, guard))
}

async fn health() -> Response {
    axum::Json(serde_json::json!({ "status": "ok" })).into_response()
}

/// Unknown API paths answer in JSON, never with the UI's HTML.
async fn api_not_found() -> ApiError {
    ApiError::API_NOT_FOUND
}

async fn method_not_allowed() -> ApiError {
    ApiError::METHOD_NOT_ALLOWED
}
