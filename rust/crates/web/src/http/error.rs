//! Refusals in the shape the UI reads: status plus `{"error": code, "request_id": id}`.

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

/// A refusal the UI shows by its code (01-FRONTEND section 2.1). The JSON body is written by
/// the boundary, which knows the request's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    retry_after: Option<u64>,
}

impl ApiError {
    /// A refusal with an HTTP status and a snake_case code.
    #[must_use]
    pub const fn new(status: StatusCode, code: &'static str) -> Self {
        Self {
            status,
            code,
            retry_after: None,
        }
    }

    /// The same refusal, telling the client to wait `seconds` before trying again.
    #[must_use]
    pub const fn retry_after(self, seconds: u64) -> Self {
        Self {
            retry_after: Some(seconds),
            ..self
        }
    }

    /// The code the UI branches on and shows.
    #[must_use]
    pub const fn code(self) -> &'static str {
        self.code
    }

    /// No such API route.
    pub const API_NOT_FOUND: Self = Self::new(StatusCode::NOT_FOUND, "api_not_found");
    /// No such file of the web UI.
    pub const ASSET_NOT_FOUND: Self = Self::new(StatusCode::NOT_FOUND, "asset_not_found");
    /// The binary carries no web UI.
    pub const FRONTEND_UNAVAILABLE: Self =
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "frontend_unavailable");
    /// The route exists but not for this method.
    pub const METHOD_NOT_ALLOWED: Self =
        Self::new(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed");
    /// `Host` is not the dashboard's name.
    pub const INVALID_HOST: Self = Self::new(StatusCode::BAD_REQUEST, "invalid_host");
    /// A state change from another site, or without `Origin`.
    pub const INVALID_ORIGIN: Self = Self::new(StatusCode::FORBIDDEN, "invalid_origin");
    /// The webmail's routes on a server without a webmail (tests of other routes).
    pub const WEBMAIL_UNAVAILABLE: Self =
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "webmail_unavailable");
    /// A state change whose body is not JSON.
    pub const JSON_REQUIRED: Self = Self::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "json_required");
    /// An upload whose body is not raw bytes.
    pub const OCTET_STREAM_REQUIRED: Self =
        Self::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "octet_stream_required");
    /// The body is larger than the boundary takes.
    pub const BODY_LIMIT_EXCEEDED: Self =
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, "body_limit_exceeded");
    /// The body did not arrive in time.
    pub const REQUEST_TIMEOUT: Self = Self::new(StatusCode::REQUEST_TIMEOUT, "request_timeout");
    /// Every request slot is taken; the UI retries a GET once after a second.
    pub const WORK_OVERLOADED: Self =
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "work_overloaded").retry_after(1);
    /// The body does not fit the route's closed schema.
    pub const INVALID_REQUEST: Self =
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request");
    /// No valid session; the UI ends its session view.
    pub const AUTHENTICATION_REQUIRED: Self =
        Self::new(StatusCode::UNAUTHORIZED, "authentication_required");
    /// A state change without the session's CSRF token (D-155).
    pub const INVALID_CSRF_TOKEN: Self = Self::new(StatusCode::FORBIDDEN, "invalid_csrf_token");
    /// The connection's client address is unknown.
    pub const PEER_UNAVAILABLE: Self = Self::new(StatusCode::BAD_REQUEST, "peer_unavailable");
    /// Something failed that the client cannot fix.
    pub const INTERNAL_ERROR: Self = Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error");
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = self.status.into_response();
        if let Some(seconds) = self.retry_after {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        }
        response.extensions_mut().insert(self);
        response
    }
}

/// The id of one request, sent back as `X-Request-Id` and in every error body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId(String);

impl RequestId {
    /// A random UUID (version 4), or `None` if the random source fails.
    #[must_use]
    pub fn generate() -> Option<Self> {
        let mut bytes = [0_u8; 16];
        SystemRandom::new().fill(&mut bytes).ok()?;
        Some(Self(uuid_text(bytes)))
    }

    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// RFC 9562 layout: version 4 in the 7th byte, variant `10` in the 9th.
fn uuid_text(mut bytes: [u8; 16]) -> String {
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let text = mailadmin_core::hex(&bytes);
    let groups = [0..8, 8..12, 12..16, 16..20, 20..32];
    groups
        .into_iter()
        .filter_map(|range| text.get(range))
        .collect::<Vec<_>>()
        .join("-")
}

/// The JSON body of a refusal.
pub(crate) fn error_body(error: ApiError, id: &RequestId) -> String {
    serde_json::json!({ "error": error.code, "request_id": id.as_str() }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ids_are_version_4_uuids() {
        let id = RequestId::generate().expect("id");
        let text = id.as_str();
        assert_eq!(text.len(), 36);
        let groups: Vec<_> = text.split('-').map(str::len).collect();
        assert_eq!(groups, [8, 4, 4, 4, 12]);
        assert_eq!(text.get(14..15), Some("4"));
        assert!(matches!(text.get(19..20), Some("8" | "9" | "a" | "b")));
        assert_ne!(RequestId::generate(), Some(id));
    }

    #[test]
    fn the_error_body_carries_code_and_id() {
        let id = RequestId(uuid_text([0; 16]));
        let body: serde_json::Value =
            serde_json::from_str(&error_body(ApiError::INVALID_HOST, &id)).expect("json");
        assert_eq!(
            body.get("error").and_then(serde_json::Value::as_str),
            Some("invalid_host")
        );
        assert_eq!(
            body.get("request_id").and_then(serde_json::Value::as_str),
            Some("00000000-0000-4000-8000-000000000000")
        );
    }

    #[test]
    fn only_overload_asks_for_a_retry() {
        let overloaded = ApiError::WORK_OVERLOADED.into_response();
        assert_eq!(
            overloaded
                .headers()
                .get(header::RETRY_AFTER)
                .map(|value| value.as_bytes()),
            Some(&b"1"[..])
        );
        let missing = ApiError::API_NOT_FOUND.into_response();
        assert!(missing.headers().get(header::RETRY_AFTER).is_none());
        assert_eq!(missing.extensions().get(), Some(&ApiError::API_NOT_FOUND));
    }
}
