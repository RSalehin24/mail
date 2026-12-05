//! The request guard every request passes before routing (01-FRONTEND sections 2.1 and 7):
//! admission, `Host`, `Origin` and JSON for state changes, the body limit, and the headers
//! every response carries.

use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, HttpBody, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tokio::sync::Semaphore;
use tokio::time::timeout;

use super::error::{ApiError, RequestId, error_body};

/// The largest request body taken, as the old dashboard (`shared/validation.py`).
pub const BODY_LIMIT: usize = 65_536;
/// The one route that takes a file: a webmail attachment, raw, up to this size (R9 10.4).
pub const UPLOAD_PATH: &str = "/api/webmail/uploads";
/// The largest attachment upload: what fits a 25 MiB message once encoded in base64.
pub const UPLOAD_LIMIT: usize = 18 * 1024 * 1024;
/// Uploads arriving at once (each is held whole in memory on a small server).
const UPLOADS_AT_ONCE: usize = 2;
/// How long an upload may take to arrive (18 MiB at about 1 Mbit/s).
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The policy of today's dashboard (01-FRONTEND section 7.4); `data:` images carry the TOTP QR.
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; img-src 'self' data:; \
    style-src 'self' 'unsafe-inline'; script-src 'self'; object-src 'none'; base-uri 'none'; \
    frame-ancestors 'none'; form-action 'self'";
/// One year; no `includeSubDomains`, because mail hosts of other domains are not ours to pin.
const STRICT_TRANSPORT_SECURITY: &str = "max-age=31536000";

/// Which of the server's names a request came by (R9 10.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServedSite {
    /// The dashboard's name (or any name during setup).
    Dashboard,
    /// The webmail's name.
    Webmail,
}

/// The longest `Host` setup mode takes (a name, or an IPv6 address with a port).
const MAX_HOST_LENGTH: usize = 260;

/// What the guard checks against.
#[derive(Debug)]
pub struct Boundary {
    host: String,
    /// The webmail's own name (`mail.<domain>`, R9 10.3); its requests are marked
    /// `ServedSite::Webmail`.
    webmail: Option<String>,
    /// Setup mode (R9 10.2): the server is reached by its IP or any name, so any single
    /// well-formed `Host` is accepted and `Origin` must match that same host.
    any_host: bool,
    admission: Arc<Semaphore>,
    uploads: Arc<Semaphore>,
    body_timeout: Duration,
}

/// Limits of the guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundaryLimits {
    /// Requests handled at once; more are refused with `503 work_overloaded`.
    pub concurrent_requests: usize,
    /// How long a request body may take to arrive.
    pub body_timeout: Duration,
}

impl Default for BoundaryLimits {
    fn default() -> Self {
        Self {
            concurrent_requests: 32,
            body_timeout: Duration::from_secs(30),
        }
    }
}

impl Boundary {
    /// A guard for the dashboard at `https://{host}`.
    #[must_use]
    pub fn new(host: &str, limits: BoundaryLimits) -> Arc<Self> {
        Self::build((host, None, false), limits)
    }

    /// A guard for the dashboard at `https://{dashboard}` and the webmail at
    /// `https://{webmail}` (R9 10.3): requests by any other name are refused.
    #[must_use]
    pub fn named(dashboard: &str, webmail: &str, limits: BoundaryLimits) -> Arc<Self> {
        Self::build((dashboard, Some(webmail), false), limits)
    }

    /// A guard for a server being set up, reached by its IP address (R9 10.2).
    #[must_use]
    pub fn any_host(limits: BoundaryLimits) -> Arc<Self> {
        Self::build(("", None, true), limits)
    }

    fn build(
        (host, webmail, any_host): (&str, Option<&str>, bool),
        limits: BoundaryLimits,
    ) -> Arc<Self> {
        Arc::new(Self {
            host: host.to_owned(),
            webmail: webmail.map(str::to_owned),
            any_host,
            admission: Arc::new(Semaphore::new(limits.concurrent_requests)),
            uploads: Arc::new(Semaphore::new(UPLOADS_AT_ONCE)),
            body_timeout: limits.body_timeout,
        })
    }

    /// The host the request must name: the configured one, or (setup mode) its own `Host`.
    fn expected_host<'a>(&'a self, headers: &'a HeaderMap) -> Option<&'a str> {
        if !self.any_host {
            let named = only_value(headers, header::HOST).and_then(|host| host.to_str().ok());
            return match (named, &self.webmail) {
                (Some(host), Some(webmail)) if host == webmail => Some(webmail),
                _ => Some(&self.host),
            };
        }
        let host = only_value(headers, header::HOST)?.to_str().ok()?;
        let well_formed = !host.is_empty()
            && host.len() <= MAX_HOST_LENGTH
            && host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-:[]".contains(&byte));
        well_formed.then_some(host)
    }

    /// Checks a request and reads its body whole, so handlers never wait on the client.
    async fn admit(&self, request: Request, id: &RequestId) -> Result<Request, ApiError> {
        self.check_host(&request)?;
        let webmail = self.webmail.as_deref().is_some_and(|webmail| {
            only_value(request.headers(), header::HOST)
                .is_some_and(|host| host.as_bytes() == webmail.as_bytes())
        });
        let upload = webmail && request.uri().path() == UPLOAD_PATH;
        if changes_state(request.method()) {
            self.check_origin(request.headers())?;
            if !upload {
                check_json(request.headers())?;
            } else if !has_media_type(request.headers(), "application/octet-stream") {
                return Err(ApiError::OCTET_STREAM_REQUIRED);
            }
        }
        let (limit, body_timeout) = if upload {
            (UPLOAD_LIMIT, UPLOAD_TIMEOUT)
        } else {
            (BODY_LIMIT, self.body_timeout)
        };
        // Held while the body arrives; dropped with this function.
        let _upload_slot = if upload {
            let slot = Arc::clone(&self.uploads).try_acquire_owned();
            Some(slot.map_err(|_| ApiError::WORK_OVERLOADED)?)
        } else {
            None
        };
        // A body announced too large is refused before a byte of it is read (and before
        // hyper sends `100 Continue`).
        if declared_length(&request) > u64::try_from(limit).unwrap_or(u64::MAX) {
            return Err(ApiError::BODY_LIMIT_EXCEEDED);
        }
        let (mut parts, body) = request.into_parts();
        let bytes = timeout(body_timeout, to_bytes(body, limit))
            .await
            .map_err(|_| ApiError::REQUEST_TIMEOUT)?
            .map_err(|_| ApiError::BODY_LIMIT_EXCEEDED)?;
        parts.extensions.insert(id.clone());
        parts.extensions.insert(if webmail {
            ServedSite::Webmail
        } else {
            ServedSite::Dashboard
        });
        Ok(Request::from_parts(parts, Body::from(bytes)))
    }

    fn check_host(&self, request: &Request) -> Result<(), ApiError> {
        let Some(expected) = self.expected_host(request.headers()) else {
            return Err(ApiError::INVALID_HOST);
        };
        let named = only_value(request.headers(), header::HOST)
            .is_some_and(|host| host.as_bytes() == expected.as_bytes());
        let uri = request.uri();
        let scheme_ok = uri.scheme_str().is_none_or(|scheme| scheme == "https");
        let authority_ok = uri
            .authority()
            .is_none_or(|authority| authority.as_str() == expected);
        if named && scheme_ok && authority_ok {
            Ok(())
        } else {
            Err(ApiError::INVALID_HOST)
        }
    }

    fn check_origin(&self, headers: &HeaderMap) -> Result<(), ApiError> {
        let host = self
            .expected_host(headers)
            .ok_or(ApiError::INVALID_ORIGIN)?;
        let expected = format!("https://{host}");
        let origin = only_value(headers, header::ORIGIN);
        if origin.is_some_and(|origin| origin.as_bytes() == expected.as_bytes()) {
            Ok(())
        } else {
            Err(ApiError::INVALID_ORIGIN)
        }
    }
}

/// The value of a header that must appear exactly once (RFC 9112 section 3.2 for `Host`).
fn only_value(headers: &HeaderMap, name: header::HeaderName) -> Option<&HeaderValue> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

/// The body length the client announced (0 when it announced none).
fn declared_length(request: &Request) -> u64 {
    let header = request.headers().get(header::CONTENT_LENGTH);
    let announced = header
        .and_then(|value| value.to_str().ok()?.parse().ok())
        .unwrap_or(0);
    announced.max(request.body().size_hint().lower())
}

/// Everything but a read can change state: extension methods get the same checks.
fn changes_state(method: &Method) -> bool {
    method != Method::GET && method != Method::HEAD
}

fn check_json(headers: &HeaderMap) -> Result<(), ApiError> {
    if has_media_type(headers, "application/json") {
        Ok(())
    } else {
        Err(ApiError::JSON_REQUIRED)
    }
}

/// Whether the body is of `expected` type (a form cannot send JSON or raw bytes cross-site
/// without a preflight).
fn has_media_type(headers: &HeaderMap, expected: &str) -> bool {
    let content_type = only_value(headers, header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let media_type = content_type.split(';').next().unwrap_or_default().trim();
    media_type.eq_ignore_ascii_case(expected)
}

/// The middleware: admits the request, runs it, and finishes the response.
pub async fn guard(
    State(boundary): State<Arc<Boundary>>,
    request: Request,
    next: Next,
) -> Response {
    let Some(id) = RequestId::generate() else {
        return ApiError::INTERNAL_ERROR.into_response();
    };
    let api = is_api(request.uri().path());
    let request = match boundary.admit(request, &id).await {
        Ok(request) => request,
        Err(error) => return finish(error.into_response(), &id, api),
    };
    // Each name serves only its own routes: the webmail's API (its UI arrives with R9 10.5)
    // by the webmail's name, everything else by the dashboard's.
    let path = request.uri().path();
    let webmail_site = request.extensions().get::<ServedSite>() == Some(&ServedSite::Webmail);
    let webmail_path = is_webmail_api(path);
    if webmail_site && !webmail_path && path != "/api/health" {
        return finish(ApiError::WEBMAIL_UNAVAILABLE.into_response(), &id, api);
    }
    if !webmail_site && webmail_path {
        return finish(ApiError::API_NOT_FOUND.into_response(), &id, api);
    }
    // Taken once the body is in: a slow client holds its connection, never a work slot.
    let Ok(_slot) = Arc::clone(&boundary.admission).try_acquire_owned() else {
        return finish(ApiError::WORK_OVERLOADED.into_response(), &id, api);
    };
    finish(next.run(request).await, &id, api)
}

fn is_api(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/")
}

fn is_webmail_api(path: &str) -> bool {
    path == "/api/webmail" || path.starts_with("/api/webmail/")
}

/// Adds the headers every response carries and writes the body of a refusal.
fn finish(mut response: Response, id: &RequestId, api: bool) -> Response {
    if let Some(error) = response.extensions().get::<ApiError>().copied() {
        let headers = std::mem::take(response.headers_mut());
        response = (response.status(), error_body(error, id)).into_response();
        response.headers_mut().extend(headers);
        let json = HeaderValue::from_static("application/json");
        response.headers_mut().insert(header::CONTENT_TYPE, json);
    }
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(id.as_str()) {
        headers.insert("x-request-id", value);
    }
    for (name, value) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::STRICT_TRANSPORT_SECURITY, STRICT_TRANSPORT_SECURITY),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    // A route may set its own, stricter framing and policy (the webmail's HTML bodies).
    for (name, value) in [
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::CONTENT_SECURITY_POLICY, CONTENT_SECURITY_POLICY),
    ] {
        headers
            .entry(name)
            .or_insert(HeaderValue::from_static(value));
    }
    if api {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_recognised_with_parameters_and_any_case() {
        let mut headers = HeaderMap::new();
        assert_eq!(check_json(&headers), Err(ApiError::JSON_REQUIRED));
        for (value, accepted) in [
            ("application/json", true),
            ("Application/JSON; charset=utf-8", true),
            ("text/plain", false),
            ("application/jsonx", false),
            ("multipart/form-data; boundary=x", false),
        ] {
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(value));
            assert_eq!(check_json(&headers).is_ok(), accepted, "{value}");
        }
    }

    #[test]
    fn only_the_api_prefix_counts_as_api() {
        assert!(is_api("/api") && is_api("/api/health") && is_api("/api/"));
        assert!(!is_api("/apis") && !is_api("/") && !is_api("/mailboxes/api"));
        assert!(is_webmail_api("/api/webmail") && is_webmail_api("/api/webmail/login"));
        assert!(!is_webmail_api("/api/webmailx") && !is_webmail_api("/webmail"));
    }
}
