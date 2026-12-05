//! Review regression (2026-12-05) for the framed HTML body (R9 10.5), end to end: a removed
//! tag must not be rebuilt by the removal itself.

#![allow(clippy::expect_used)]

mod support;

use std::path::Path;

use mailadmin_auth::PasswordHasher;
use mailadmin_core::{Address, Secret};
use mailadmin_store::{Flags, FolderId, NewMessage};
use mailadmin_web::http::{Assets, Boundary, BoundaryLimits, router};
use serde_json::{Value, json};
use support::{HOST, exchange_with};

const PASSWORD: &str = "correct horse battery staple";

fn message(html: &str) -> String {
    format!(
        "From: Eve <eve@example.net>\r\nTo: mail@rsalehin24.me\r\nSubject: Hi\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Transfer-Encoding: quoted-printable\r\n\r\n{html}\r\n"
    )
}

async fn framed(name: &str, html: &str) -> String {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("directory");
    let parts = support::parts(&directory, Assets::empty());
    let app = router(
        Boundary::named("admin.mail.example.org", HOST, BoundaryLimits::default()),
        parts.dashboard,
    );
    let address = Address::parse("mail@rsalehin24.me").expect("address");
    let hash = PasswordHasher::new()
        .hash(&Secret::new(PASSWORD.to_owned()))
        .expect("hash");
    let inbox = {
        let mut store = parts.store.lock().expect("store");
        let account = store.create_account(&address, 1).expect("account");
        store
            .set_password_hash(&address, &hash, 1)
            .expect("password");
        let inbox = store
            .folders(account)
            .expect("folders")
            .into_iter()
            .find(|folder| folder.name == "INBOX")
            .expect("inbox")
            .id;
        let bytes = message(html);
        store
            .deliver(
                FolderId(inbox.0),
                NewMessage {
                    bytes: bytes.as_bytes(),
                    internal_date: 1_700_000_000,
                    flags: Flags::default(),
                },
            )
            .expect("deliver");
        inbox.0
    };
    let body = json!({ "email": "mail@rsalehin24.me", "password": PASSWORD }).to_string();
    let login = format!(
        "POST /api/webmail/login HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\
         Origin: https://{HOST}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let reply = exchange_with(app.clone(), login.as_bytes()).await;
    let cookie = reply
        .header("set-cookie")
        .and_then(|cookie| cookie.split(';').next())
        .expect("cookie")
        .to_owned();
    let get = |path: String| {
        format!(
            "GET {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nCookie: {cookie}\r\n\r\n"
        )
    };
    let list = exchange_with(
        app.clone(),
        get(format!("/api/webmail/messages?folder={inbox}")).as_bytes(),
    )
    .await
    .json();
    let id = list
        .pointer("/items/0/id")
        .and_then(Value::as_i64)
        .expect("id");
    exchange_with(
        app,
        get(format!("/api/webmail/messages/{id}/html")).as_bytes(),
    )
    .await
    .body
}

#[tokio::test]
async fn a_removed_tag_cannot_be_rebuilt_around_another() {
    let html = "<<meta>meta http-equiv=3Drefresh content=3D\"0;url=3Dhttps://t.example/a\">\
        <me<meta>ta http-equiv=3Drefresh content=3D0;url=3Dhttps://t.example/b>\
        <<link>link rel=3Dpreconnect href=3Dhttps://t.example>";
    let body = framed("webmail-review-splice", html).await;
    let lower = body.to_ascii_lowercase();
    assert!(
        !lower.contains("<meta") && !lower.contains("<link"),
        "{body}"
    );
}
