//! `GET /api/backups` (00-INVENTORY 1.7.6): snapshots or runs, in the old shapes.

use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use mailadmin_store::{BackupRun, SnapshotRow};
use serde::Deserialize;
use serde_json::{Value, json};

use super::error::ApiError;
use super::state::{Dashboard, require_session};
use crate::recovery::PAGE_SIZES;

/// The backup route, below `/api`; it needs a session.
pub(crate) fn routes(dashboard: &Dashboard) -> Router<Dashboard> {
    Router::new()
        .route("/api/backups", get(list))
        .route_layer(from_fn_with_state(dashboard.clone(), require_session))
}

#[derive(Deserialize)]
struct ListQuery {
    page: Option<i64>,
    page_size: Option<i64>,
    kind: Option<String>,
}

async fn list(
    State(dashboard): State<Dashboard>,
    query: Result<Query<ListQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, ApiError> {
    let invalid = || ApiError::new(StatusCode::BAD_REQUEST, "invalid_pagination");
    let Query(query) = query.map_err(|_| invalid())?;
    let (page, size) = (query.page.unwrap_or(1), query.page_size.unwrap_or(10));
    if page < 1 || !PAGE_SIZES.contains(&size) {
        return Err(invalid());
    }
    let operations = match query.kind.as_deref() {
        None | Some("snapshots") => false,
        Some("operations") => true,
        Some(_) => return Err(ApiError::INVALID_REQUEST),
    };
    let desk = dashboard.backups.clone();
    let body = tokio::task::spawn_blocking(move || {
        let (items, total, shown) = if operations {
            let found = desk.runs((page, size))?;
            (
                found.items.iter().map(run_json).collect::<Vec<_>>(),
                found.total,
                found.page,
            )
        } else {
            let found = desk.snapshots((page, size))?;
            (
                found.items.iter().map(snapshot_json).collect(),
                found.total,
                found.page,
            )
        };
        let observation = desk
            .last_run()?
            .map(|run| json!({ "id": 1, "observed": run.updated, "error": run.error }));
        Ok::<Value, mailadmin_store::StoreError>(json!({
            "protocol": 1, "items": items, "total": total, "page": shown,
            "page_size": size, "observation": observation, "busy": false,
        }))
    })
    .await
    .map_err(|_| ApiError::INTERNAL_ERROR)?
    .map_err(|_| ApiError::INTERNAL_ERROR)?;
    Ok(axum::Json(body).into_response())
}

fn snapshot_json(row: &SnapshotRow) -> Value {
    let verification = row.verified.then(|| json!({ "verified_at": row.observed }));
    json!({
        "id": row.id, "cutoff": row.cutoff, "observed": row.observed,
        "verification": verification, "temporary_pin": false, "cleanup": {},
    })
}

fn run_json(run: &BackupRun) -> Value {
    json!({
        "id": run.id.to_string(), "kind": run.kind, "snapshot": run.snapshot,
        "state": run.state, "phase": run.state, "created": run.created,
        "updated": run.updated, "error": run.error, "result": { "cleanup": {} },
    })
}
