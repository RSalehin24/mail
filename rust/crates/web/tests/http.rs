//! The HTTP boundary through hyper, as a browser meets it (01-FRONTEND sections 2.1 and 7).

#![allow(clippy::expect_used)]

#[path = "../../net/tests/tls_support/mod.rs"]
mod tls_support;

use std::sync::Arc;
use std::time::Duration;

use mailadmin_net::TlsSource;
use mailadmin_web::http::{
    Assets, Boundary, BoundaryLimits, ClientAddress, HttpsServer, HttpsSettings, router,
    serve_connection,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};

const HOST: &str = "mail.example.org";
const ORIGIN: &str = "https://mail.example.org";

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).expect("json body")
    }

    /// A refusal: JSON with the code, and the same id as `X-Request-Id`.
    fn assert_error(&self, status: u16, code: &str) {
        assert_eq!(self.status, status, "{}", self.head);
        assert_eq!(self.header("content-type"), Some("application/json"));
        let body = self.json();
        assert_eq!(
            body.get("error").and_then(serde_json::Value::as_str),
            Some(code)
        );
        assert_eq!(
            body.get("request_id").and_then(serde_json::Value::as_str),
            self.header("x-request-id")
        );
    }
}

fn parse(raw: &[u8]) -> Reply {
    let text = String::from_utf8_lossy(raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("head");
    let status = head.get(9..12).expect("status").parse().expect("number");
    Reply {
        status,
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

fn assets() -> Arc<Assets> {
    Assets::new([
        ("index.html".to_owned(), b"<!doctype html>".to_vec()),
        ("assets/index-abc.js".to_owned(), b"export {}".to_vec()),
    ])
}

fn app(limits: BoundaryLimits) -> axum::Router {
    router(Boundary::new(HOST, limits), assets())
}

/// Sends `request` over one in-memory connection and reads the reply until it closes.
async fn exchange_with(app: axum::Router, request: &[u8]) -> Reply {
    let (mut client, server) = tokio::io::duplex(256 * 1024);
    let (_stop, stopping) = watch::channel(false);
    let address = ClientAddress("192.0.2.7".parse().expect("ip"));
    let header_read = Duration::from_secs(5);
    tokio::spawn(serve_connection(
        server,
        (app, address),
        header_read,
        stopping,
    ));
    client.write_all(request).await.expect("write");
    let mut raw = Vec::new();
    client.read_to_end(&mut raw).await.expect("read");
    parse(&raw)
}

async fn exchange(request: &str) -> Reply {
    exchange_with(app(BoundaryLimits::default()), request.as_bytes()).await
}

fn get(path: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n")
}

fn post(path: &str, extra: &str, body: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n{extra}\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn json_post(path: &str, body: &str) -> String {
    let extra = format!("Origin: {ORIGIN}\r\nContent-Type: application/json\r\n");
    post(path, &extra, body)
}

#[tokio::test]
async fn health_answers_with_every_security_header() {
    let reply = exchange(&get("/api/health")).await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply
            .json()
            .get("status")
            .and_then(serde_json::Value::as_str),
        Some("ok")
    );
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(reply.header("referrer-policy"), Some("no-referrer"));
    assert_eq!(reply.header("x-frame-options"), Some("DENY"));
    assert_eq!(
        reply.header("strict-transport-security"),
        Some("max-age=31536000")
    );
    let policy = reply.header("content-security-policy").expect("csp");
    assert!(policy.starts_with("default-src 'self';") && policy.contains("frame-ancestors 'none'"));
    assert_eq!(reply.header("x-request-id").map(str::len), Some(36));
}

#[tokio::test]
async fn another_host_name_is_refused() {
    let request = get("/api/health").replace(HOST, "evil.example.net");
    exchange(&request).await.assert_error(400, "invalid_host");
    let request = get("/api/health").replace(HOST, &format!("{HOST}:8443"));
    exchange(&request).await.assert_error(400, "invalid_host");
    let missing = "GET /api/health HTTP/1.1\r\nConnection: close\r\n\r\n";
    let reply = exchange(missing).await;
    // hyper itself refuses HTTP/1.1 without Host, or the guard does; either way no answer.
    assert!(reply.status == 400, "{}", reply.head);
    let absolute = format!(
        "GET https://evil.example.net/api/health HTTP/1.1\r\nHost: {HOST}\r\n\
         Connection: close\r\n\r\n"
    );
    exchange(&absolute).await.assert_error(400, "invalid_host");
}

#[tokio::test]
async fn state_changes_need_our_origin_and_json() {
    let reply = exchange(&post("/api/x", "Content-Type: application/json\r\n", "{}")).await;
    reply.assert_error(403, "invalid_origin");
    let other = "Origin: https://evil.example.net\r\nContent-Type: application/json\r\n";
    exchange(&post("/api/x", other, "{}"))
        .await
        .assert_error(403, "invalid_origin");
    let plain = format!("Origin: {ORIGIN}\r\nContent-Type: text/plain\r\n");
    exchange(&post("/api/x", &plain, "{}"))
        .await
        .assert_error(415, "json_required");
    let form = format!("Origin: {ORIGIN}\r\n");
    exchange(&post("/api/x", &form, "a=b"))
        .await
        .assert_error(415, "json_required");
    // Past the guard, an unknown route is a JSON 404, never the UI.
    exchange(&json_post("/api/x", "{}"))
        .await
        .assert_error(404, "api_not_found");
}

#[tokio::test]
async fn delete_with_a_body_passes_the_guard() {
    let request = json_post("/api/accounts/a%40b.me", "{}").replacen("POST", "DELETE", 1);
    exchange(&request).await.assert_error(404, "api_not_found");
}

#[tokio::test]
async fn a_body_over_64_kib_is_refused() {
    let at_limit = "x".repeat(65_536);
    let reply = exchange(&json_post("/api/x", &at_limit)).await;
    reply.assert_error(404, "api_not_found");
    let over = "x".repeat(65_537);
    let reply = exchange(&json_post("/api/x", &over)).await;
    reply.assert_error(413, "body_limit_exceeded");
}

#[tokio::test]
async fn a_body_that_never_arrives_times_out() {
    let limits = BoundaryLimits {
        body_timeout: Duration::from_millis(100),
        ..BoundaryLimits::default()
    };
    let request = json_post("/api/x", "{}").replace("Content-Length: 2", "Content-Length: 10");
    let (mut client, server) = tokio::io::duplex(64 * 1024);
    let (_stop, stopping) = watch::channel(false);
    let address = ClientAddress("192.0.2.7".parse().expect("ip"));
    let serving = (app(limits), address);
    tokio::spawn(serve_connection(
        server,
        serving,
        Duration::from_secs(5),
        stopping,
    ));
    client.write_all(request.as_bytes()).await.expect("write");
    let mut raw = vec![0_u8; 4096];
    let read = client.read(&mut raw).await.expect("read");
    parse(raw.get(..read).expect("slice")).assert_error(408, "request_timeout");
}

#[tokio::test]
async fn when_every_slot_is_taken_the_reply_is_overloaded_with_retry_after() {
    let limits = BoundaryLimits {
        concurrent_requests: 0,
        ..BoundaryLimits::default()
    };
    let reply = exchange_with(app(limits), get("/api/health").as_bytes()).await;
    reply.assert_error(503, "work_overloaded");
    assert_eq!(reply.header("retry-after"), Some("1"));
    assert_eq!(reply.header("cache-control"), Some("no-store"));
}

#[tokio::test]
async fn wrong_methods_are_405_in_json() {
    exchange(&json_post("/api/health", "{}"))
        .await
        .assert_error(405, "method_not_allowed");
    exchange(&json_post("/settings", "{}"))
        .await
        .assert_error(405, "method_not_allowed");
}

#[tokio::test]
async fn client_routes_get_the_ui_and_unknown_files_do_not() {
    for path in [
        "/",
        "/settings",
        "/mailboxes/a%40b.me/forwarding",
        "/mailboxes/a@b.me",
    ] {
        let reply = exchange(&get(path)).await;
        assert_eq!(reply.status, 200, "{path}");
        assert_eq!(reply.body, "<!doctype html>");
        assert_eq!(reply.header("cache-control"), Some("no-cache"));
        assert_eq!(
            reply.header("content-type"),
            Some("text/html; charset=utf-8")
        );
        assert!(reply.header("content-security-policy").is_some());
    }
    let script = exchange(&get("/assets/index-abc.js")).await;
    assert_eq!(script.status, 200);
    assert_eq!(script.header("content-type"), Some("text/javascript"));
    assert_eq!(
        script.header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    exchange(&get("/assets/gone.js"))
        .await
        .assert_error(404, "asset_not_found");
    exchange(&get("/robots.txt"))
        .await
        .assert_error(404, "asset_not_found");
}

#[tokio::test]
async fn a_binary_without_the_ui_says_so() {
    let bare = router(
        Boundary::new(HOST, BoundaryLimits::default()),
        Assets::new([]),
    );
    let reply = exchange_with(bare, get("/settings").as_bytes()).await;
    reply.assert_error(503, "frontend_unavailable");
}

#[tokio::test]
async fn head_sends_headers_without_a_body() {
    let request = get("/").replacen("GET", "HEAD", 1);
    let reply = exchange(&request).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, "");
    assert_eq!(reply.header("content-length"), Some("15"));
}

#[tokio::test]
async fn a_revalidated_index_is_304() {
    let first = exchange(&get("/")).await;
    let etag = first.header("etag").expect("etag").to_owned();
    let request = get("/").replace("\r\n\r\n", &format!("\r\nIf-None-Match: {etag}\r\n\r\n"));
    let reply = exchange(&request).await;
    assert_eq!(reply.status, 304);
    assert_eq!(reply.body, "");
}

#[tokio::test]
async fn an_idle_kept_alive_connection_is_closed() {
    let (mut client, server) = tokio::io::duplex(64 * 1024);
    let (_stop, stopping) = watch::channel(false);
    let serving = (
        app(BoundaryLimits::default()),
        ClientAddress("192.0.2.7".parse().expect("ip")),
    );
    tokio::spawn(serve_connection(
        server,
        serving,
        Duration::from_millis(200),
        stopping,
    ));
    let request = get("/api/health").replace("Connection: close\r\n", "");
    client.write_all(request.as_bytes()).await.expect("write");
    let mut raw = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut raw)).await;
    assert!(read.is_ok(), "the idle connection stayed open");
    assert_eq!(parse(&raw).status, 200);
}

#[tokio::test]
async fn https_serves_with_tls_and_stops_on_request() {
    let directory = tempfile::tempdir().expect("dir");
    let certificate = tls_support::certificate(directory.path(), HOST);
    let tls = Arc::new(TlsSource::from_pem(&certificate.chain, &certificate.key).expect("tls"));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let server = HttpsServer::new(
        HttpsSettings::default(),
        app(BoundaryLimits::default()),
        tls,
    );
    let (stop, stopped) = oneshot::channel::<()>();
    let serving = tokio::spawn(server.serve(listener, async {
        let _ = stopped.await;
    }));
    let connector = tls_support::connector(&certificate.chain, &rustls::version::TLS13);
    let tcp = TcpStream::connect(address).await.expect("connect");
    let name = rustls::pki_types::ServerName::try_from(HOST).expect("name");
    let mut stream = connector.connect(name, tcp).await.expect("handshake");
    let reply = request_over(&mut stream, &get("/api/health")).await;
    assert_eq!(reply.status, 200);
    stop.send(()).expect("stop");
    tokio::time::timeout(Duration::from_secs(15), serving)
        .await
        .expect("stopped in time")
        .expect("joined");
}

async fn request_over<Stream: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut Stream,
    request: &str,
) -> Reply {
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut raw = Vec::new();
    // A TLS peer may close without close_notify; what arrived is enough.
    let _ = stream.read_to_end(&mut raw).await;
    parse(&raw)
}

// Regression tests from the 2026-12-03 break-test.

#[tokio::test]
async fn an_announced_oversize_body_is_refused_at_once_without_a_slot() {
    let limits = BoundaryLimits {
        concurrent_requests: 0,
        body_timeout: Duration::from_secs(30),
    };
    let request =
        json_post("/api/x", "{}").replace("Content-Length: 2", "Content-Length: 99999999999");
    let reply = tokio::time::timeout(
        Duration::from_secs(5),
        exchange_with(app(limits), request.as_bytes()),
    )
    .await
    .expect("answered at once");
    // Refused before admission: with no slots at all, the answer is still 413.
    reply.assert_error(413, "body_limit_exceeded");
    let get = get("/api/health").replace("\r\n\r\n", "\r\nContent-Length: 70000\r\n\r\n");
    let reply = exchange_with(app(BoundaryLimits::default()), get.as_bytes()).await;
    reply.assert_error(413, "body_limit_exceeded");
}

#[tokio::test]
async fn a_slow_body_does_not_hold_a_work_slot() {
    let limits = BoundaryLimits {
        concurrent_requests: 1,
        body_timeout: Duration::from_secs(30),
    };
    let app = app(limits);
    let (mut slow, server) = tokio::io::duplex(64 * 1024);
    let (_stop, stopping) = watch::channel(false);
    let address = ClientAddress("192.0.2.8".parse().expect("ip"));
    tokio::spawn(serve_connection(
        server,
        (app.clone(), address),
        Duration::from_secs(30),
        stopping,
    ));
    let partial = json_post("/api/x", "{}").replace("Content-Length: 2", "Content-Length: 10");
    slow.write_all(partial.as_bytes()).await.expect("write");
    tokio::time::sleep(Duration::from_millis(50)).await;
    let reply = exchange_with(app, get("/api/health").as_bytes()).await;
    assert_eq!(reply.status, 200, "{}", reply.head);
}

#[tokio::test]
async fn the_bare_api_prefix_never_serves_html() {
    exchange(&get("/api/"))
        .await
        .assert_error(404, "api_not_found");
    exchange(&json_post("/api/", "{}"))
        .await
        .assert_error(404, "api_not_found");
}

#[tokio::test]
async fn repeated_host_origin_or_content_type_is_refused() {
    let twice = get("/api/health").replace("\r\n\r\n", "\r\nHost: evil.example.net\r\n\r\n");
    exchange(&twice).await.assert_error(400, "invalid_host");
    let same_twice = get("/api/health").replace("\r\n\r\n", &format!("\r\nHost: {HOST}\r\n\r\n"));
    exchange(&same_twice)
        .await
        .assert_error(400, "invalid_host");
    let origins = format!(
        "Origin: {ORIGIN}\r\nOrigin: https://evil.example.net\r\nContent-Type: application/json\r\n"
    );
    exchange(&post("/api/x", &origins, "{}"))
        .await
        .assert_error(403, "invalid_origin");
    let types = format!(
        "Origin: {ORIGIN}\r\nContent-Type: application/json\r\nContent-Type: text/plain\r\n"
    );
    exchange(&post("/api/x", &types, "{}"))
        .await
        .assert_error(415, "json_required");
}

#[tokio::test]
async fn an_absolute_uri_must_say_https() {
    let plain = format!(
        "GET http://{HOST}/api/health HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n"
    );
    exchange(&plain).await.assert_error(400, "invalid_host");
    let secure = plain.replacen("http://", "https://", 1);
    assert_eq!(exchange(&secure).await.status, 200);
}

#[tokio::test]
async fn extension_methods_need_origin_and_json_too() {
    let request =
        post("/api/x", "Content-Type: application/json\r\n", "{}").replacen("POST", "PROPFIND", 1);
    exchange(&request).await.assert_error(403, "invalid_origin");
}
