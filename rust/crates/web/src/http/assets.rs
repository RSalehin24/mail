//! The built web UI and the single-page fallback (01-FRONTEND sections 7.2 and 7.3).

use std::collections::HashMap;
use std::sync::Arc;

use aws_lc_rs::digest::{SHA256, digest};
use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use super::boundary::ServedSite;
use super::error::ApiError;

const INDEX: &str = "index.html";
/// The webmail's page, served for client routes by the webmail's name (R9 10.5).
const WEBMAIL: &str = "webmail.html";
/// A precompressed copy of a file sits beside it with this suffix (made by `make ui`).
const GZIP_SUFFIX: &str = ".gz";
/// Client routes under this prefix end in addresses, which contain dots.
const MAILBOX_ROUTES: &str = "mailboxes/";

/// One encoding of a file: its bytes and their strong `ETag`.
#[derive(Debug)]
struct Encoded {
    body: Bytes,
    etag: String,
}

impl Encoded {
    fn new(body: Bytes) -> Self {
        let etag = format!(
            "\"{}\"",
            mailadmin_core::hex(digest(&SHA256, &body).as_ref())
        );
        Self { body, etag }
    }
}

/// One file of the UI with the headers it is served with.
#[derive(Debug)]
struct Asset {
    plain: Encoded,
    /// The gzip copy, sent to browsers that accept it (saves egress, D-144 cost goal).
    gzip: Option<Encoded>,
    content_type: &'static str,
    cache_control: &'static str,
}

impl Asset {
    fn new(path: &str, body: Bytes) -> Self {
        Self {
            plain: Encoded::new(body),
            gzip: None,
            content_type: content_type(path),
            cache_control: cache_control(path),
        }
    }

    fn response(&self, request: &HeaderMap) -> Response {
        let gzip = self.gzip.as_ref().filter(|_| accepts_gzip(request));
        let chosen = gzip.unwrap_or(&self.plain);
        let fresh = request
            .get_all(header::IF_NONE_MATCH)
            .iter()
            .filter_map(|tags| tags.to_str().ok())
            .any(|tags| matches_any(tags, &chosen.etag));
        let status = if fresh {
            StatusCode::NOT_MODIFIED
        } else {
            StatusCode::OK
        };
        let body = if fresh {
            Bytes::new()
        } else {
            chosen.body.clone()
        };
        let mut response = (status, body).into_response();
        let headers = response.headers_mut();
        for (name, value) in [
            (header::CONTENT_TYPE, self.content_type),
            (header::CACHE_CONTROL, self.cache_control),
        ] {
            headers.insert(name, HeaderValue::from_static(value));
        }
        if let Ok(etag) = HeaderValue::from_str(&chosen.etag) {
            headers.insert(header::ETAG, etag);
        }
        if self.gzip.is_some() {
            headers.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
        }
        if gzip.is_some() {
            headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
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
    /// The UI made of `files` (path and content; embedded files are not copied); `X.gz`
    /// becomes the gzip copy of `X`.
    #[must_use]
    pub fn new<Body: Into<Bytes>>(files: impl IntoIterator<Item = (String, Body)>) -> Arc<Self> {
        let (compressed, plain): (Vec<_>, Vec<_>) = files
            .into_iter()
            .map(|(path, body)| (path, body.into()))
            .partition(|(path, _)| path.ends_with(GZIP_SUFFIX));
        let mut files: HashMap<String, Asset> = plain
            .into_iter()
            .map(|(path, body)| {
                let asset = Asset::new(&path, body);
                (path, asset)
            })
            .collect();
        for (path, body) in compressed {
            let original = path.trim_end_matches(GZIP_SUFFIX);
            // A `.gz` without its original is never asked for by the UI; it is not served.
            if let Some(asset) = files.get_mut(original) {
                asset.gzip = Some(Encoded::new(body));
            }
        }
        Arc::new(Self { files })
    }

    /// No UI: client routes answer `503 frontend_unavailable`.
    #[must_use]
    pub fn empty() -> Arc<Self> {
        Arc::default()
    }

    /// Path, size and SHA-256 of every file, sorted by path, for release evidence.
    #[must_use]
    pub fn listing(&self) -> Vec<(String, usize, String)> {
        let mut listing: Vec<_> = self
            .files
            .iter()
            .map(|(path, asset)| {
                let hash = asset.plain.etag.trim_matches('"').to_owned();
                (path.clone(), asset.plain.body.len(), hash)
            })
            .collect();
        listing.sort();
        listing
    }

    /// The file a non-API path names, or the page `entry` for a client route.
    fn find(&self, path: &str, entry: &str) -> Result<&Asset, ApiError> {
        if let Some(asset) = self.files.get(path) {
            return Ok(asset);
        }
        let last = path.rsplit('/').next().unwrap_or_default();
        if last.contains('.') && !path.starts_with(MAILBOX_ROUTES) {
            return Err(ApiError::ASSET_NOT_FOUND);
        }
        self.files.get(entry).ok_or(ApiError::FRONTEND_UNAVAILABLE)
    }
}

/// Serves every path that is not an API route: client routes get the dashboard's page, or by
/// the webmail's name the webmail's.
pub async fn fallback(
    State(assets): State<Arc<Assets>>,
    site: Option<Extension<ServedSite>>,
    (method, uri): (Method, Uri),
    headers: HeaderMap,
) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return ApiError::METHOD_NOT_ALLOWED.into_response();
    }
    let entry = match site {
        Some(Extension(ServedSite::Webmail)) => WEBMAIL,
        _ => INDEX,
    };
    let path = uri.path().trim_start_matches('/');
    match assets.find(path, entry) {
        Ok(asset) => asset.response(&headers),
        Err(error) => error.into_response(),
    }
}

/// Whether `Accept-Encoding` takes gzip (or `*`) with a weight above zero (RFC 9110 12.5.3).
fn accepts_gzip(request: &HeaderMap) -> bool {
    request
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|item| {
            let mut parts = item.split(';').map(str::trim);
            let coding = parts.next().unwrap_or_default();
            let named = coding.eq_ignore_ascii_case("gzip") || coding == "*";
            named && !parts.any(zero_weight)
        })
}

/// `q=0`, `q=0.0`, ... (the weight is at most three decimals).
fn zero_weight(parameter: &str) -> bool {
    parameter
        .split_once('=')
        .filter(|(name, _)| name.trim().eq_ignore_ascii_case("q"))
        .is_some_and(|(_, weight)| {
            weight
                .trim()
                .bytes()
                .all(|byte| byte == b'0' || byte == b'.')
        })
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
    if path == INDEX || path == WEBMAIL {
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
            (WEBMAIL.to_owned(), b"<webmail>".to_vec()),
            ("assets/index-abc.js".to_owned(), b"js".to_vec()),
            ("favicon.svg".to_owned(), b"<svg/>".to_vec()),
        ])
    }

    #[test]
    fn files_client_routes_and_unknown_files_are_told_apart() {
        let assets = assets();
        let body = |path: &str| {
            assets
                .find(path, INDEX)
                .map(|asset| asset.plain.body.to_vec())
        };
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
        // By the webmail's name a client route gets the webmail's page; files stay files.
        let webmail = |path: &str| {
            assets
                .find(path, WEBMAIL)
                .map(|asset| asset.plain.body.to_vec())
        };
        assert_eq!(webmail("inbox"), Ok(b"<webmail>".to_vec()));
        assert_eq!(webmail("assets/index-abc.js"), Ok(b"js".to_vec()));
        let empty = Assets::empty();
        assert_eq!(
            empty.find("settings", INDEX).map(|_| ()),
            Err(ApiError::FRONTEND_UNAVAILABLE)
        );
    }

    #[test]
    fn each_kind_of_file_has_its_caching_and_type() {
        assert_eq!(cache_control(INDEX), "no-cache");
        assert_eq!(cache_control(WEBMAIL), "no-cache");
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
        let asset = assets.find("favicon.svg", INDEX).expect("asset");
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
    fn a_browser_that_takes_gzip_gets_the_gzip_copy_with_its_own_etag() {
        let assets = Assets::new([
            ("assets/index-abc.js".to_owned(), b"plain".to_vec()),
            ("assets/index-abc.js.gz".to_owned(), b"zipped".to_vec()),
            ("orphan.js.gz".to_owned(), b"zipped".to_vec()),
            ("favicon.svg".to_owned(), b"<svg/>".to_vec()),
        ]);
        let asset = assets.find("assets/index-abc.js", INDEX).expect("asset");
        let plain = asset.response(&HeaderMap::new());
        assert_eq!(plain.headers().get(header::CONTENT_ENCODING), None);
        assert_eq!(
            plain.headers().get(header::VARY).map(HeaderValue::as_bytes),
            Some(&b"accept-encoding"[..])
        );
        let mut request = HeaderMap::new();
        request.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("br, gzip;q=0.8"),
        );
        let zipped = asset.response(&request);
        assert_eq!(
            zipped
                .headers()
                .get(header::CONTENT_ENCODING)
                .map(HeaderValue::as_bytes),
            Some(&b"gzip"[..])
        );
        assert_ne!(
            zipped.headers().get(header::ETAG),
            plain.headers().get(header::ETAG)
        );
        let without = assets
            .find("favicon.svg", INDEX)
            .expect("asset")
            .response(&request);
        assert_eq!(without.headers().get(header::VARY), None);
        assert_eq!(
            assets.find("orphan.js.gz", INDEX).map(|_| ()),
            Err(ApiError::ASSET_NOT_FOUND)
        );
        let listed: Vec<String> = assets
            .listing()
            .into_iter()
            .map(|(path, _, _)| path)
            .collect();
        assert_eq!(listed, ["assets/index-abc.js", "favicon.svg"]);
    }

    #[test]
    fn gzip_must_be_named_with_a_weight_above_zero() {
        let takes = |value: &'static str| {
            let mut request = HeaderMap::new();
            request.insert(header::ACCEPT_ENCODING, HeaderValue::from_static(value));
            accepts_gzip(&request)
        };
        for yes in [
            "gzip",
            "GZIP",
            "deflate, gzip",
            "*",
            "gzip;q=0.001",
            "gzip; q=1",
        ] {
            assert!(takes(yes), "{yes}");
        }
        for no in [
            "identity",
            "br",
            "gzip;q=0",
            "gzip; q=0.000",
            "x-gzip",
            "*;q=0",
        ] {
            assert!(!takes(no), "{no}");
        }
        assert!(!accepts_gzip(&HeaderMap::new()));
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
