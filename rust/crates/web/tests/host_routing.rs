//! Host routing (R9 10.3, 10.5): a finished site serves the dashboard at `admin.mail.<domain>`
//! and the webmail at `mail.<domain>` (each its own page and API), refuses any other name, and
//! checks `Origin` against the name each request came by.

#![allow(clippy::expect_used)]

mod support;

use std::path::Path;
use std::sync::OnceLock;

use mailadmin_web::http::{Assets, Boundary, BoundaryLimits, Dashboard, router};
use support::exchange_with;

const ADMIN: &str = "admin.mail.example.org";
const MAIL: &str = "mail.example.org";

fn shared() -> &'static Dashboard {
    static SHARED: OnceLock<Dashboard> = OnceLock::new();
    SHARED.get_or_init(|| {
        let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join("web-host-routing");
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("directory");
        let pages = [
            ("index.html".to_owned(), b"dashboard page".to_vec()),
            ("webmail.html".to_owned(), b"webmail page".to_vec()),
        ];
        support::dashboard(&directory, Assets::new(pages))
    })
}

fn app() -> axum::Router {
    router(
        Boundary::named(ADMIN, MAIL, BoundaryLimits::default()),
        shared().clone(),
    )
}

fn get(host: &str, path: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
}

fn post(host: &str, origin: &str, path: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\n\
         Content-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    )
}

#[tokio::test]
async fn each_name_serves_its_own_page_and_api() {
    let status = exchange_with(app(), get(ADMIN, "/api/status").as_bytes()).await;
    assert_eq!(status.status, 200, "{}", status.body);
    let webmail_health = exchange_with(app(), get(MAIL, "/api/health").as_bytes()).await;
    assert_eq!(webmail_health.status, 200);
    let webmail_dashboard = exchange_with(app(), get(MAIL, "/api/status").as_bytes()).await;
    assert_eq!(webmail_dashboard.status, 404);
    assert!(
        webmail_dashboard.body.contains("api_not_found"),
        "{}",
        webmail_dashboard.body
    );
    let webmail_page = exchange_with(app(), get(MAIL, "/settings").as_bytes()).await;
    assert_eq!(webmail_page.status, 200);
    assert_eq!(webmail_page.body, "webmail page");
    let dashboard_page = exchange_with(app(), get(ADMIN, "/settings").as_bytes()).await;
    assert_eq!(dashboard_page.body, "dashboard page");
}

#[tokio::test]
async fn other_names_and_cross_name_origins_are_refused() {
    for host in ["203.0.113.7", "example.org", "evil.example"] {
        let reply = exchange_with(app(), get(host, "/api/health").as_bytes()).await;
        assert_eq!(reply.status, 400, "{host}");
        assert!(
            reply.body.contains("invalid_host"),
            "{host}: {}",
            reply.body
        );
    }
    // A form on the webmail's name cannot post to the dashboard.
    let crossed = exchange_with(
        app(),
        post(ADMIN, &format!("https://{MAIL}"), "/api/logout").as_bytes(),
    )
    .await;
    assert_eq!(crossed.status, 403);
    assert!(crossed.body.contains("invalid_origin"), "{}", crossed.body);
}
