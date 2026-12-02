//! The built web UI and the single-page fallback (01-FRONTEND sections 7.2 and 7.3).

use std::collections::HashMap;
use std::sync::Arc;

use aws_lc_rs::digest::{SHA256, digest};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use super::error::ApiError;

const INDEX: &str = "index.html";
/// Client routes under this prefix end in addresses, which contain dots.
const MAILBOX_ROUTES: &str = "mailboxes/";

/// One file of the UI with the headers it is served with.
#[derive(Debug)]
struct Asset {
    body: Bytes,
    content_type: &'static str,
    cache_control: &'static str,
    etag: String,
}

impl Asset {
    fn new(path: &str, body: Vec<u8>) -> Self {
        let etag = format!(
            "\"{}\"",
            mailadmin_core::hex(digest(&SHA256, &body).as_ref())
        );
        Self {
            content_type: content_type(path),
            cache_control: cache_control(path),
            body: Bytes::from(body),
            etag,
        }
    }

    fn response(&self, request: &HeaderMap) -> Response {
        let fresh = request
            .get_all(header::IF_NONE_MATCH)
            .iter()
            .filter_map(|tags| tags.to_str().ok())
            .any(|tags| matches_any(tags, &self.etag));
        let status = if fresh {
            StatusCode::NOT_MODIFIED
        } else {
            StatusCode::OK
        };
        let body = if fresh {
            Bytes::new()
        } else {
            self.body.clone()
        };
        let mut response = (status, body).into_response();
        let headers = response.headers_mut();
        for (name, value) in [
            (header::CONTENT_TYPE, self.content_type),
            (header::CACHE_CONTROL, self.cache_control),
        ] {
            headers.insert(name, HeaderValue::from_static(value));
        }
        if let Ok(etag) = HeaderValue::from_str(&self.etag) {
            headers.insert(header::ETAG, etag);
        }
        response
    }
}

/// The files of the built UI by path without the leading `/` (`index.html`,
/// `assets/index-<hash>.js`, `favicon.svg`, ...).
#[derive(Debug, Default)]
pub struct Assets {
    files: HashMap<String, Asset>,
}

impl Assets {
    /// The UI made of `files` (path and content).
    #[must_use]
    pub fn new(files: impl IntoIterator<Item = (String, Vec<u8>)>) -> Arc<Self> {
        let files = files
            .into_iter()
            .map(|(path, body)| {
                let asset = Asset::new(&path, body);
                (path, asset)
            })
            .collect();
        Arc::new(Self { files })
    }

    /// The file a non-API path names, or the UI's `index.html` for a client route.
    fn find(&self, path: &str) -> Result<&Asset, ApiError> {
        if let Some(asset) = self.files.get(path) {
            return Ok(asset);
        }
        let last = path.rsplit('/').next().unwrap_or_default();
        if last.contains('.') && !path.starts_with(MAILBOX_ROUTES) {
            return Err(ApiError::ASSET_NOT_FOUND);
        }
        self.files.get(INDEX).ok_or(ApiError::FRONTEND_UNAVAILABLE)
    }
}

/// Serves every path that is not an API route.
pub async fn fallback(
    State(assets): State<Arc<Assets>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return ApiError::METHOD_NOT_ALLOWED.into_response();
    }
    let path = uri.path().trim_start_matches('/');
    match assets.find(path) {
        Ok(asset) => asset.response(&headers),
        Err(error) => error.into_response(),
    }
}

/// `If-None-Match` uses the weak comparison over a list of tags, or `*` (RFC 9110 13.1.2).
fn matches_any(tags: &str, etag: &str) -> bool {
    tags.split(',').map(str::trim).any(|tag| {
        let tag = tag.strip_prefix("W/").unwrap_or(tag);
        tag == "*" || tag == etag
    })
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, extension)| extension) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript",
        Some("css") => "text/css",
        Some("svg") => "image/svg+xml",
        Some("webmanifest") => "application/manifest+json",
        Some("png") => "image/png",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// Hashed build files never change; `index.html` is always revalidated so a new binary is
/// picked up on reload; the few unhashed files are kept for an hour.
fn cache_control(path: &str) -> &'static str {
    if path == INDEX {
        "no-cache"
    } else if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=3600"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assets() -> Arc<Assets> {
        Assets::new([
            (INDEX.to_owned(), b"<html>".to_vec()),
            ("assets/index-abc.js".to_owned(), b"js".to_vec()),
            ("favicon.svg".to_owned(), b"<svg/>".to_vec()),
        ])
    }

    #[test]
    fn files_client_routes_and_unknown_files_are_told_apart() {
        let assets = assets();
        let body = |path: &str| assets.find(path).map(|asset| asset.body.to_vec());
        assert_eq!(body("assets/index-abc.js"), Ok(b"js".to_vec()));
        assert_eq!(body(""), Ok(b"<html>".to_vec()));
        assert_eq!(body("settings"), Ok(b"<html>".to_vec()));
        assert_eq!(
            body("mailboxes/a%40b.me/forwarding"),
            Ok(b"<html>".to_vec())
        );
        assert_eq!(body("mailboxes/a@b.me"), Ok(b"<html>".to_vec()));
        assert_eq!(body("assets/gone.js"), Err(ApiError::ASSET_NOT_FOUND));
        assert_eq!(body("robots.txt"), Err(ApiError::ASSET_NOT_FOUND));
        let empty = Assets::new([]);
        assert_eq!(
            empty.find("settings").map(|_| ()),
            Err(ApiError::FRONTEND_UNAVAILABLE)
        );
    }

    #[test]
    fn each_kind_of_file_has_its_caching_and_type() {
        assert_eq!(cache_control(INDEX), "no-cache");
        assert_eq!(
            cache_control("assets/index-abc.js"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(cache_control("favicon.svg"), "public, max-age=3600");
        assert_eq!(content_type(INDEX), "text/html; charset=utf-8");
        assert_eq!(content_type("assets/a.css"), "text/css");
        assert_eq!(
            content_type("manifest.webmanifest"),
            "application/manifest+json"
        );
        assert_eq!(content_type("noextension"), "application/octet-stream");
    }

    #[test]
    fn a_matching_etag_gets_304_without_a_body() {
        let assets = assets();
        let asset = assets.find("favicon.svg").expect("asset");
        let full = asset.response(&HeaderMap::new());
        assert_eq!(full.status(), StatusCode::OK);
        let etag = full.headers().get(header::ETAG).expect("etag").clone();
        let mut request = HeaderMap::new();
        request.insert(header::IF_NONE_MATCH, etag);
        assert_eq!(asset.response(&request).status(), StatusCode::NOT_MODIFIED);
        request.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"other\""));
        assert_eq!(asset.response(&request).status(), StatusCode::OK);
    }

    #[test]
    fn if_none_match_takes_lists_weak_tags_and_a_star() {
        let tag = "\"abc\"";
        assert!(matches_any("\"abc\"", tag));
        assert!(matches_any("W/\"abc\"", tag));
        assert!(matches_any("\"x\", W/\"abc\"", tag));
        assert!(matches_any("*", tag));
        assert!(!matches_any("\"abcd\", \"ab\"", tag));
        assert!(!matches_any("", tag));
    }
}
