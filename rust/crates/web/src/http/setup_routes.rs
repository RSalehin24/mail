//! Setup mode (R9 10.2, 11-PRODUCT section 3a): a server with no site yet serves only this,
//! on any host (its IP address): the UI, `GET /api/health`, `GET /api/status` (which says
//! setup is required) and one form, `POST /api/setup/site`, guarded by the one-time code from
//! `mailadmin bootstrap`. Saving the site asks the server to restart into normal mode.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use mailadmin_core::{Address, Secret, is_domain};
use mailadmin_store::{SiteSettings, Store};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::watch;

use super::assets::{Assets, fallback};
use super::boundary::{Boundary, guard};
use super::error::ApiError;
use super::state::{Body, now};
use crate::{Enrollment, SecretKeys};

const MAIL_PREFIX: &str = "mail.";
const ADMIN_PREFIX: &str = "admin.mail.";

/// What setup mode works with.
#[derive(Clone)]
pub struct SetupMode {
    /// The store the site is saved in.
    pub store: Arc<Mutex<Store>>,
    /// The keys the one-time code is checked with.
    pub keys: Arc<SecretKeys>,
    /// The built web UI.
    pub assets: Arc<Assets>,
    /// Set to `true` once the site is saved: the server then restarts into normal mode.
    pub saved: watch::Sender<bool>,
}

impl axum::extract::FromRef<SetupMode> for Arc<Assets> {
    fn from_ref(mode: &SetupMode) -> Self {
        Arc::clone(&mode.assets)
    }
}

/// The whole of setup mode, behind `boundary` (which takes any host).
pub fn setup_router(boundary: Arc<Boundary>, mode: SetupMode) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/status", get(status))
        .route("/api/setup/site", post(save_site))
        .route("/api/{*rest}", any(not_available))
        .fallback(fallback)
        .with_state(mode)
        .layer(from_fn_with_state(boundary, guard))
}

async fn health() -> Response {
    axum::Json(json!({ "status": "ok" })).into_response()
}

async fn status() -> Response {
    axum::Json(json!({ "status": "ok", "setup": "site_required" })).into_response()
}

async fn not_available() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "setup_required")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SiteRequest {
    token: String,
    owner: String,
    domain: String,
    postmaster: String,
}

/// The site the form describes, checked; `None` names what is wrong.
fn site_from(request: &SiteRequest) -> Result<SiteSettings, &'static str> {
    let domain = request
        .domain
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if !is_domain(&domain) || !domain.contains('.') {
        return Err("invalid_domain");
    }
    let owner = Address::parse(request.owner.trim()).map_err(|_| "invalid_owner")?;
    let postmaster = Address::parse(&format!("{}@{domain}", request.postmaster.trim()))
        .map_err(|_| "invalid_postmaster")?;
    if postmaster.is_reserved() {
        return Err("reserved_postmaster");
    }
    Ok(SiteSettings {
        mail_host: format!("{MAIL_PREFIX}{domain}"),
        admin_host: format!("{ADMIN_PREFIX}{domain}"),
        primary_domain: domain,
        postmaster: postmaster.as_str().to_owned(),
        owner: owner.as_str().to_owned(),
        acme_directory: "off".to_owned(),
        dns_update: false,
        finished: false,
    })
}

async fn save_site(
    State(mode): State<SetupMode>,
    body: Body<SiteRequest>,
) -> Result<Response, ApiError> {
    let Body(request) = body;
    for (value, limit) in [
        (&request.token, 128),
        (&request.owner, 254),
        (&request.domain, 253),
        (&request.postmaster, 64),
    ] {
        if value.len() > limit {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_request",
            ));
        }
    }
    let site = site_from(&request)
        .map_err(|code| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, code))?;
    let token = Secret::new(request.token);
    let worker = mode.clone();
    let saved = tokio::task::spawn_blocking(move || -> Result<(), ApiError> {
        let now = now();
        let mut store = worker.store.lock().map_err(|_| ApiError::INTERNAL_ERROR)?;
        Enrollment::new(&mut store, &worker.keys)
            .check(&token, now)
            .map_err(|_| ApiError::new(StatusCode::FORBIDDEN, "setup_denied"))?;
        if store
            .site_settings()
            .map_err(|_| ApiError::INTERNAL_ERROR)?
            .is_some()
        {
            return Err(ApiError::new(StatusCode::CONFLICT, "site_already_set"));
        }
        store
            .save_site_settings(&site, now)
            .map(drop)
            .map_err(|_| ApiError::INTERNAL_ERROR)
    })
    .await
    .map_err(|_| ApiError::INTERNAL_ERROR)?;
    saved?;
    mode.saved.send_replace(true);
    Ok(axum::Json(json!({ "saved": true, "restarting": true })).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(domain: &str, postmaster: &str) -> SiteRequest {
        SiteRequest {
            token: String::new(),
            owner: "owner@example.org".to_owned(),
            domain: domain.to_owned(),
            postmaster: postmaster.to_owned(),
        }
    }

    #[test]
    fn the_form_gives_the_mail_and_admin_hosts() {
        let site = site_from(&request(" Example.COM. ", "mail")).expect("site");
        assert_eq!(site.primary_domain, "example.com");
        assert_eq!(site.mail_host, "mail.example.com");
        assert_eq!(site.admin_host, "admin.mail.example.com");
        assert_eq!(site.postmaster, "mail@example.com");
        assert_eq!(
            (site.acme_directory.as_str(), site.dns_update),
            ("off", false)
        );
    }

    #[test]
    fn a_bad_domain_or_postmaster_is_named() {
        assert_eq!(
            site_from(&request("localhost", "mail")),
            Err("invalid_domain")
        );
        assert_eq!(
            site_from(&request("a b.com", "mail")),
            Err("invalid_domain")
        );
        assert_eq!(
            site_from(&request("example.com", "no one")),
            Err("invalid_postmaster")
        );
        assert_eq!(
            site_from(&request("example.com", "postmaster")),
            Err("reserved_postmaster")
        );
    }
}
