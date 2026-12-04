//! The Setup checklist's routes (R9 10.2): its state, its actions, and the backup settings.

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;

use super::error::ApiError;
use super::state::{Body, Dashboard, authorized, now, require_session, within};
use crate::sign_in::Need;
use crate::site_setup::{BackupForm, SiteSetup, SiteSetupError, backup_secrets};

/// The checklist routes, below `/api`; every one needs a session.
pub(crate) fn routes(dashboard: &Dashboard) -> Router<Dashboard> {
    Router::new()
        .route("/api/setup/checklist", get(checklist))
        .route("/api/setup/names", post(names))
        .route("/api/setup/certificate", post(certificate))
        .route("/api/setup/records", post(records))
        .route("/api/setup/finish", post(finish))
        .route("/api/settings/backup", get(backup_status).put(save_backup))
        .route_layer(from_fn_with_state(dashboard.clone(), require_session))
}

type Reply = Result<Response, ApiError>;

fn refusal(error: SiteSetupError) -> ApiError {
    match error {
        SiteSetupError::NotReady(_) => ApiError::new(StatusCode::CONFLICT, "setup_not_ready"),
        SiteSetupError::Invalid(_) => {
            ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_setup_value")
        }
        SiteSetupError::Provider(_) => {
            ApiError::new(StatusCode::BAD_GATEWAY, "setup_provider_failed")
        }
        SiteSetupError::Internal => ApiError::INTERNAL_ERROR,
    }
}

fn desk(dashboard: &Dashboard) -> Result<SiteSetup, ApiError> {
    dashboard
        .site_setup
        .clone()
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "setup_unavailable"))
}

/// The work's outcome: the checklist again, or why it failed (logged with the detail).
fn answer(desk: &SiteSetup, outcome: Result<(), SiteSetupError>) -> Reply {
    if let Err(error) = outcome {
        tracing::warn!(component = "site_setup", %error, "setup step failed");
        return Err(refusal(error));
    }
    let checklist = desk.checklist().map_err(refusal)?;
    Ok(axum::Json(checklist).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

async fn checklist(State(dashboard): State<Dashboard>) -> Reply {
    let desk = desk(&dashboard)?;
    let worker = desk.clone();
    let checklist = tokio::task::spawn_blocking(move || worker.checklist())
        .await
        .map_err(|_| ApiError::INTERNAL_ERROR)?
        .map_err(refusal)?;
    Ok(axum::Json(checklist).into_response())
}

async fn names(State(dashboard): State<Dashboard>, headers: HeaderMap, _: Body<Empty>) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let desk = desk(&dashboard)?;
    let outcome = desk.point_names(now()).await;
    answer(&desk, outcome)
}

async fn certificate(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    _: Body<Empty>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let desk = desk(&dashboard)?;
    let outcome = desk.issue_certificate(now()).await;
    answer(&desk, outcome)
}

async fn records(State(dashboard): State<Dashboard>, headers: HeaderMap, _: Body<Empty>) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let desk = desk(&dashboard)?;
    let outcome = desk.publish_records(now()).await;
    // The records' checks run now, so the checklist shows the result.
    if outcome.is_ok()
        && let Ok(domains) = dashboard.domains.list()
    {
        for domain in domains.into_iter().filter(|domain| domain.primary) {
            if let Err(error) = dashboard.domains.refresh(&domain.name, now()).await {
                tracing::warn!(component = "site_setup", %error, "checking the primary domain failed");
            }
        }
    }
    answer(&desk, outcome)
}

async fn finish(State(dashboard): State<Dashboard>, headers: HeaderMap, _: Body<Empty>) -> Reply {
    authorized(&dashboard, &headers, (Need::Recent, true)).await?;
    let desk = desk(&dashboard)?;
    let outcome = desk.finish(now());
    answer(&desk, outcome)
}

async fn backup_status(State(dashboard): State<Dashboard>) -> Reply {
    let desk = desk(&dashboard)?;
    let status = tokio::task::spawn_blocking(move || desk.backup_status())
        .await
        .map_err(|_| ApiError::INTERNAL_ERROR)?
        .map_err(refusal)?;
    Ok(axum::Json(status).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupRequest {
    endpoint: String,
    bucket: String,
    prefix: String,
    password: String,
    key_id: String,
    secret: String,
}

async fn save_backup(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    body: Body<BackupRequest>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Recent, true)).await?;
    let Body(request) = body;
    for (value, limit) in [
        (&request.endpoint, 253),
        (&request.bucket, 63),
        (&request.prefix, 64),
        (&request.password, 1024),
        (&request.key_id, 256),
        (&request.secret, 256),
    ] {
        within(value, limit)?;
    }
    let desk = desk(&dashboard)?;
    let form = BackupForm {
        endpoint: request.endpoint.trim().to_ascii_lowercase(),
        bucket: request.bucket.trim().to_owned(),
        prefix: request.prefix.trim().to_owned(),
        secrets: backup_secrets(
            request.password,
            request.key_id.trim().to_owned(),
            request.secret.trim().to_owned(),
        ),
    };
    let worker = desk.clone();
    let outcome = tokio::task::spawn_blocking(move || worker.save_backup(&form, now()))
        .await
        .map_err(|_| ApiError::INTERNAL_ERROR)?;
    answer(&desk, outcome)
}
