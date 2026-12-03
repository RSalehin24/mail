//! Recovery routes (00-INVENTORY 1.7): the deletion policy, the deleted list and deletion.
//! Restore is a VM command (D-210).

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use mailadmin_store::{RecoveryPolicy, RecoveryRecord};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::error::ApiError;
use super::state::{Body, Dashboard, authorized, now, require_session, within};
use crate::recovery::{DeleteRequest, PAGE_SIZES, RecoveryError};
use crate::sign_in::Need;

/// Longest address and confirmation, as the old schema had them.
const EMAIL_MAX: usize = 256;

/// The recovery routes, below `/api`; every one needs a session.
pub(crate) fn routes(dashboard: &Dashboard) -> Router<Dashboard> {
    Router::new()
        .route("/api/recovery/policy", get(policy).put(set_policy))
        .route("/api/recovery/mailboxes", get(mailboxes))
        .route("/api/recovery/delete", post(delete))
        .route_layer(from_fn_with_state(dashboard.clone(), require_session))
}

type Reply = Result<Response, ApiError>;

fn refusal(error: RecoveryError) -> ApiError {
    let (status, code) = match error {
        RecoveryError::ConfirmationRequired => {
            (StatusCode::BAD_REQUEST, "deletion_confirmation_required")
        }
        RecoveryError::InvalidRetention => (StatusCode::BAD_REQUEST, "invalid_retention"),
        RecoveryError::Disabled => (StatusCode::FORBIDDEN, "deletion_disabled"),
        RecoveryError::Protected => (StatusCode::FORBIDDEN, "protected_recipient"),
        RecoveryError::PermanentDisabled => (StatusCode::FORBIDDEN, "permanent_deletion_disabled"),
        RecoveryError::PolicyChanged => (StatusCode::CONFLICT, "recovery_policy_changed"),
        RecoveryError::InvalidPolicy => (StatusCode::BAD_REQUEST, "recovery_policy_invalid"),
        RecoveryError::NotFound => (StatusCode::NOT_FOUND, "account_not_found"),
        RecoveryError::InvalidAddress => (StatusCode::BAD_REQUEST, "invalid_address"),
        RecoveryError::InvalidRequestId => (StatusCode::BAD_REQUEST, "invalid_request_id"),
        RecoveryError::RequestConflict => (StatusCode::CONFLICT, "request_id_conflict"),
        RecoveryError::TooLarge => (StatusCode::CONFLICT, "mailbox_too_large_to_archive"),
        RecoveryError::Internal => return ApiError::INTERNAL_ERROR,
    };
    ApiError::new(status, code)
}

/// Runs blocking recovery work on the blocking pool.
async fn blocking<T, Work>(work: Work) -> Result<T, ApiError>
where
    T: Send + 'static,
    Work: FnOnce() -> Result<T, RecoveryError> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result.map_err(refusal),
        Err(_) => Err(ApiError::INTERNAL_ERROR),
    }
}

fn policy_json(policy: &RecoveryPolicy) -> Value {
    let protected: Map<String, Value> = policy
        .protected
        .iter()
        .map(|(email, reason)| (email.clone(), json!(reason)))
        .collect();
    json!({ "protocol": 1, "policy": {
        "schema_version": 1,
        "revision": policy.revision,
        "enabled": policy.enabled,
        "permanent_deletion_enabled": policy.permanent_deletion_enabled,
        "default_retention": policy.default_retention,
        "protected": protected,
    }})
}

async fn policy(State(dashboard): State<Dashboard>) -> Reply {
    let desk = dashboard.recovery.clone();
    let policy = blocking(move || desk.policy()).await?;
    Ok(axum::Json(policy_json(&policy)).into_response())
}

/// The policy as the client sends it: all six fields and no others.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyFields {
    schema_version: i64,
    revision: i64,
    enabled: bool,
    permanent_deletion_enabled: bool,
    default_retention: String,
    protected: std::collections::BTreeMap<String, String>,
}

async fn set_policy(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    body: Body<Map<String, Value>>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Recent, true)).await?;
    let mut body = body.0;
    let invalid = || refusal(RecoveryError::InvalidPolicy);
    // Any field but these two is a policy mistake, as the old schema reported it.
    if body
        .keys()
        .any(|key| key != "policy" && key != "acknowledged")
    {
        return Err(invalid());
    }
    if body.get("acknowledged") != Some(&Value::Bool(true)) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "policy_acknowledgment_required",
        ));
    }
    let policy = body.remove("policy").ok_or_else(invalid)?;
    let fields: PolicyFields = serde_json::from_value(policy)
        .ok()
        .filter(|fields: &PolicyFields| fields.schema_version == 1)
        .ok_or_else(|| refusal(RecoveryError::InvalidPolicy))?;
    let policy = RecoveryPolicy {
        revision: fields.revision,
        enabled: fields.enabled,
        permanent_deletion_enabled: fields.permanent_deletion_enabled,
        default_retention: fields.default_retention,
        protected: fields.protected.into_iter().collect(),
    };
    let desk = dashboard.recovery.clone();
    let saved = blocking(move || desk.set_policy(&policy)).await?;
    Ok(axum::Json(policy_json(&saved)).into_response())
}

#[derive(Deserialize)]
struct PageQuery {
    page: Option<i64>,
    page_size: Option<i64>,
}

async fn mailboxes(
    State(dashboard): State<Dashboard>,
    query: Result<Query<PageQuery>, axum::extract::rejection::QueryRejection>,
) -> Reply {
    let invalid = || ApiError::new(StatusCode::BAD_REQUEST, "invalid_pagination");
    let Query(query) = query.map_err(|_| invalid())?;
    let (page, size) = (query.page.unwrap_or(1), query.page_size.unwrap_or(10));
    if page < 1 || !PAGE_SIZES.contains(&size) {
        return Err(invalid());
    }
    let desk = dashboard.recovery.clone();
    let found = blocking(move || desk.page((page, size))).await?;
    let at = now();
    let items: Vec<Value> = found
        .records
        .iter()
        .map(|record| record_json(record, at))
        .collect();
    Ok(axum::Json(json!({
        "protocol": 1, "mailboxes": items, "next_cursor": null,
        "total": found.total, "page": found.page, "page_size": size,
    }))
    .into_response())
}

fn record_json(record: &RecoveryRecord, now: i64) -> Value {
    json!({
        "id": record.id, "email": record.email, "state": record.state,
        "retention": record.retention, "deleted_at": record.deleted_at,
        "deadline": record.deadline, "policy_revision": record.policy_revision,
        "display_name": record.display_name, "updated_at": record.updated_at,
        "recovery_available": record.available(now), "phase": record.state,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteBody {
    request_id: String,
    email: String,
    confirmation: String,
    #[serde(default)]
    acknowledged: bool,
    retention: String,
    policy_revision: i64,
    #[serde(default)]
    permanent: bool,
}

async fn delete(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
    body: Body<DeleteBody>,
) -> Reply {
    authorized(&dashboard, &headers, (Need::Confirmed, true)).await?;
    let body = body.0;
    within(&body.email, EMAIL_MAX)?;
    within(&body.confirmation, EMAIL_MAX)?;
    let request = DeleteRequest {
        request_id: body.request_id,
        email: body.email,
        confirmation: body.confirmation,
        acknowledged: body.acknowledged,
        retention: body.retention,
        policy_revision: body.policy_revision,
        permanent: body.permanent,
    };
    let request_id = request.request_id.clone();
    let desk = dashboard.recovery.clone();
    blocking(move || desk.delete(&request, now())).await?;
    Ok(axum::Json(json!({
        "protocol": 1, "request_id": request_id, "state": "complete", "error": "",
    }))
    .into_response())
}
