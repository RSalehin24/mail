//! Webmail compose (R9 10.4), from the break-test of 2026-12-05: Bcc, the `draft` field, refused sends, caps, hostile originals and line endings.

#![allow(clippy::expect_used)]

mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};

use mailadmin_auth::PasswordHasher;
use mailadmin_core::{Address, Secret};
use mailadmin_store::{Flags, FolderId, NewMessage, Store};
use mailadmin_web::http::{Assets, Boundary, BoundaryLimits, router};
use serde_json::{Value, json};
use support::{HOST, Reply, exchange_with};

const ADMIN: &str = "admin.mail.example.org";
const PASSWORD: &str = "correct horse battery staple";
const ME: &str = "mail@rsalehin24.me";

struct Site {
    app: axum::Router,
    store: Arc<Mutex<Store>>,
}

struct Signed {
    token: String,
    csrf: String,
}

impl Site {
    fn new(name: &str) -> Self {
        let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("directory");
        let parts = support::parts(&directory, Assets::empty());
        let app = router(
            Boundary::named(ADMIN, HOST, BoundaryLimits::default()),
            parts.dashboard,
        );
        Self {
            app,
            store: parts.store,
        }
    }

    /// A mailbox with the test password; returns its INBOX id.
    fn mailbox(&self, address: &str) -> i64 {
        let address = Address::parse(address).expect("address");
        let hash = PasswordHasher::new()
            .hash(&Secret::new(PASSWORD.to_owned()))
            .expect("hash");
        let mut store = self.store.lock().expect("store");
        let account = store.create_account(&address, 1).expect("account");
        store
            .set_password_hash(&address, &hash, 1)
            .expect("password");
        store
            .folder_id(account, "INBOX")
            .expect("read")
            .expect("inbox")
            .0
    }

    fn special(&self, address: &str, special: &str) -> i64 {
        let store = self.store.lock().expect("store");
        let account = store
            .find_account(&Address::parse(address).expect("address"))
            .expect("read")
            .expect("account");
        store
            .folders(account)
            .expect("folders")
            .into_iter()
            .find(|folder| folder.special_use.as_deref() == Some(special))
            .map(|folder| folder.id.0)
            .expect("folder")
    }

    fn deliver(&self, folder: i64, bytes: &[u8]) -> i64 {
        let mut store = self.store.lock().expect("store");
        let uid = store
            .deliver(
                FolderId(folder),
                NewMessage {
                    bytes,
                    internal_date: 1_700_000_000,
                    flags: Flags::default(),
                },
            )
            .expect("deliver");
        store
            .message_id(FolderId(folder), uid)
            .expect("read")
            .expect("id")
    }

    fn raw(&self, id: i64) -> Option<Vec<u8>> {
        let store = self.store.lock().expect("store");
        let (_, folder, uid) = store.message_place(id).expect("read")?;
        Some(store.read(folder, uid).expect("bytes"))
    }

    fn count(&self, folder: i64) -> u64 {
        let store = self.store.lock().expect("store");
        store
            .folder_page(FolderId(folder), (0, 1000))
            .expect("page")
            .items
            .len() as u64
    }

    /// Every queued recipient with the bytes its row points at.
    fn queued(&self) -> Vec<(String, Vec<u8>)> {
        let mut store = self.store.lock().expect("store");
        let due = store.due_outbound(i64::MAX - 1, 500).expect("due").rows;
        due.iter()
            .map(|row| {
                (
                    row.recipient.as_str().to_owned(),
                    store.outbound_message(&row.file).expect("bytes"),
                )
            })
            .collect()
    }

    async fn sign_in(&self, address: &str) -> Signed {
        let body = json!({ "email": address, "password": PASSWORD }).to_string();
        let raw = format!(
            "POST /api/webmail/login HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\
             Origin: https://{HOST}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let reply = exchange_with(self.app.clone(), raw.as_bytes()).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        let cookie = reply.header("set-cookie").expect("cookie").to_owned();
        let token = cookie
            .split(';')
            .next()
            .and_then(|pair| pair.strip_prefix("__Host-webmail="))
            .expect("token")
            .to_owned();
        let csrf = reply
            .json()
            .pointer("/csrf")
            .and_then(Value::as_str)
            .expect("csrf")
            .to_owned();
        Signed { token, csrf }
    }

    async fn post_text(&self, signed: &Signed, path: &str, body: &str) -> Reply {
        let raw = format!(
            "POST {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\
             Cookie: __Host-webmail={}\r\nOrigin: https://{HOST}\r\n\
             Content-Type: application/json\r\nX-CSRF-Token: {}\r\n\
             Content-Length: {}\r\n\r\n{body}",
            signed.token,
            signed.csrf,
            body.len()
        );
        exchange_with(self.app.clone(), raw.as_bytes()).await
    }

    async fn post(&self, signed: &Signed, path: &str, body: &Value) -> Reply {
        self.post_text(signed, path, &body.to_string()).await
    }
}

fn copy_id(reply: &Reply, pointer: &str) -> i64 {
    reply
        .json()
        .pointer(pointer)
        .and_then(Value::as_i64)
        .expect("id")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn header_section(bytes: &[u8]) -> String {
    let all = text(bytes);
    all.split("\r\n\r\n").next().unwrap_or_default().to_owned()
}

/// A hostile original: a Message-ID and `count` short references.
fn with_references(count: usize, id: &str) -> Vec<u8> {
    let references: Vec<String> = (0..count).map(|number| format!("<{number}@x>")).collect();
    format!(
        "From: a@example.net\r\nTo: {ME}\r\nSubject: thread\r\nMessage-ID: <{id}>\r\n\
         References: {}\r\n\r\nbody\r\n",
        references.join(" ")
    )
    .into_bytes()
}

#[tokio::test]
async fn bcc_never_reaches_queued_bytes_or_local_copies() {
    let site = Site::new("webmail-compose-bcc");
    site.mailbox(ME);
    let local = site.mailbox("colleague@rsalehin24.me");
    let hidden = site.mailbox("hidden@rsalehin24.me");
    let signed = site.sign_in(ME).await;
    let sent = site
        .post(
            &signed,
            "/api/webmail/send",
            &json!({ "to": ["friend@example.com"], "cc": ["colleague@rsalehin24.me"],
                     "bcc": ["secret@example.net", "HIDDEN@rsalehin24.me"], "text": "x" }),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.body);
    let queued = site.queued();
    assert_eq!(queued.len(), 2);
    for (_, bytes) in &queued {
        let head = header_section(bytes).to_ascii_lowercase();
        assert!(!head.contains("bcc"), "{head}");
        assert!(!head.contains("secret@"), "{head}");
        assert!(!head.contains("hidden@"), "{head}");
    }
    for folder in [local, hidden] {
        assert_eq!(site.count(folder), 1);
    }
}

#[tokio::test]
async fn the_draft_field_cannot_remove_an_inbox_or_sent_message() {
    let site = Site::new("webmail-compose-draft-field");
    let inbox = site.mailbox(ME);
    let signed = site.sign_in(ME).await;
    let kept = site.deliver(
        inbox,
        b"From: a@example.net\r\nSubject: keep\r\n\r\nkeep\r\n",
    );
    for path in ["/api/webmail/drafts", "/api/webmail/send"] {
        let reply = site
            .post(
                &signed,
                path,
                &json!({ "to": ["friend@example.com"], "draft": kept }),
            )
            .await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        assert!(site.raw(kept).is_some(), "{path} removed an inbox message");
    }
    // Its own Sent copy is not a draft either.
    let sent = site
        .post(
            &signed,
            "/api/webmail/send",
            &json!({ "to": ["friend@example.com"] }),
        )
        .await;
    let copy = copy_id(&sent, "/copy");
    site.post(
        &signed,
        "/api/webmail/send",
        &json!({ "to": ["friend@example.com"], "draft": copy }),
    )
    .await;
    assert!(site.raw(copy).is_some());
}

#[tokio::test]
async fn a_refused_send_keeps_the_draft_and_writes_no_sent_copy() {
    let site = Site::new("webmail-compose-refused");
    site.mailbox(ME);
    let signed = site.sign_in(ME).await;
    let sent_folder = site.special(ME, "\\Sent");
    let draft = copy_id(
        &site
            .post(
                &signed,
                "/api/webmail/drafts",
                &json!({ "text": "keep me" }),
            )
            .await,
        "/id",
    );
    site.post(
        &signed,
        "/api/webmail/send",
        &json!({ "to": ["missing@rsalehin24.me"], "draft": draft }),
    )
    .await
    .assert_error(422, "recipient_refused");
    // Use up the hourly rate (100 recipients) with two sends of 50.
    for round in 0..2 {
        let to: Vec<String> = (0..50)
            .map(|n| format!("r{round}x{n}@example.com"))
            .collect();
        let reply = site
            .post(&signed, "/api/webmail/send", &json!({ "to": to }))
            .await;
        assert_eq!(reply.status, 200, "{}", reply.body);
    }
    site.post(
        &signed,
        "/api/webmail/send",
        &json!({ "to": ["late@example.com"], "draft": draft }),
    )
    .await
    .assert_error(503, "sending_limit");
    assert!(site.raw(draft).is_some(), "draft lost after a refusal");
    assert_eq!(site.count(sent_folder), 2);
}

#[tokio::test]
async fn the_recipient_cap_counts_every_list_and_case_variants_once() {
    let site = Site::new("webmail-compose-cap");
    site.mailbox(ME);
    let signed = site.sign_in(ME).await;
    let to: Vec<String> = (0..20).map(|n| format!("t{n}@example.com")).collect();
    let cc: Vec<String> = (0..20).map(|n| format!("c{n}@example.com")).collect();
    let bcc: Vec<String> = (0..11).map(|n| format!("b{n}@example.com")).collect();
    site.post(
        &signed,
        "/api/webmail/send",
        &json!({ "to": to, "cc": cc, "bcc": bcc }),
    )
    .await
    .assert_error(422, "too_many_recipients");
    let variants: Vec<String> = (0..60)
        .map(|n| {
            if n % 2 == 0 {
                "Same@Example.com".to_owned()
            } else {
                "same@example.COM".to_owned()
            }
        })
        .collect();
    let reply = site
        .post(&signed, "/api/webmail/send", &json!({ "to": variants }))
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(site.queued().len(), 1);
}

#[tokio::test]
async fn sender_cannot_be_chosen_by_the_request() {
    let site = Site::new("webmail-compose-from");
    site.mailbox(ME);
    site.mailbox("boss@rsalehin24.me");
    let signed = site.sign_in(ME).await;
    site.post(
        &signed,
        "/api/webmail/send",
        &json!({ "to": ["a@example.com"], "from": "boss@rsalehin24.me" }),
    )
    .await
    .assert_error(422, "invalid_request");
    for address in [
        "a@example.com\r\nFrom: boss@rsalehin24.me",
        "Boss <boss@rsalehin24.me>",
        "jösé@example.com",
    ] {
        site.post(&signed, "/api/webmail/send", &json!({ "to": [address] }))
            .await
            .assert_error(400, "invalid_recipient");
    }
}

#[tokio::test]
async fn odd_but_valid_content_is_sent() {
    let site = Site::new("webmail-compose-odd");
    site.mailbox(ME);
    let signed = site.sign_in(ME).await;
    for body in [
        json!({ "to": ["a@example.com"] }),
        json!({ "to": ["a@example.com"], "subject": "Grüße \u{2028} 🎉".repeat(100), "text": "\u{0}\r\n.\r\nline" }),
        json!({ "to": ["a@example.com"], "subject": "x".repeat(998), "text": "y".repeat(5000) }),
    ] {
        let reply = site.post(&signed, "/api/webmail/send", &body).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
    }
    let big = json!({ "to": ["a@example.com"], "text": "z".repeat(70 * 1024) });
    site.post(&signed, "/api/webmail/send", &big)
        .await
        .assert_error(413, "body_limit_exceeded");
}

#[tokio::test]
async fn padded_addresses_are_written_trimmed() {
    let site = Site::new("webmail-compose-padded");
    site.mailbox(ME);
    let signed = site.sign_in(ME).await;
    let reply = site
        .post(
            &signed,
            "/api/webmail/send",
            &json!({ "to": [" Friend@Example.com\t"] }),
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let (_, bytes) = site.queued().pop().expect("queued");
    let head = header_section(&bytes);
    assert!(
        head.contains("To: <Friend@Example.com>") || head.contains("To: <friend@example.com>"),
        "{head}"
    );
}

#[tokio::test]
async fn a_reply_to_a_message_with_many_references_is_sent() {
    let site = Site::new("webmail-compose-references");
    let inbox = site.mailbox(ME);
    let signed = site.sign_in(ME).await;
    let original = site.deliver(inbox, &with_references(12_000, "last@x"));
    let reply = site
        .post(
            &signed,
            "/api/webmail/send",
            &json!({ "to": ["a@example.net"], "in_reply_to": original }),
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
}

#[tokio::test]
async fn a_reply_to_a_message_with_a_huge_message_id_is_sent() {
    let site = Site::new("webmail-compose-long-id");
    let inbox = site.mailbox(ME);
    let signed = site.sign_in(ME).await;
    let id = format!("{}@x", "i".repeat(150_000));
    let original = site.deliver(inbox, &with_references(1, &id));
    let reply = site
        .post(
            &signed,
            "/api/webmail/send",
            &json!({ "to": ["a@example.net"], "in_reply_to": original }),
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
}

#[tokio::test]
async fn drafts_are_held_to_the_message_size_cap() {
    let site = Site::new("webmail-compose-draft-size");
    let inbox = site.mailbox(ME);
    let signed = site.sign_in(ME).await;
    let payload = format!("{}\r\n", "A".repeat(998)).repeat(20 * 1024);
    let original = format!(
        "From: a@example.net\r\nSubject: big\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nx\r\n\
         --b\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=big.bin\r\n\
         Content-Transfer-Encoding: 7bit\r\n\r\n{payload}\r\n--b--\r\n"
    );
    let original = site.deliver(inbox, original.as_bytes());
    site.post(
        &signed,
        "/api/webmail/send",
        &json!({ "to": ["a@example.net"], "forward": original }),
    )
    .await
    .assert_error(422, "message_too_big");
    // A draft forwarding it is over the cap too: refused, nothing stored.
    site.post(
        &signed,
        "/api/webmail/drafts",
        &json!({ "forward": original }),
    )
    .await
    .assert_error(422, "message_too_big");
}

/// Whether `bytes` holds a CR not followed by LF, or an LF not preceded by CR.
fn has_bare_newline(bytes: &[u8]) -> bool {
    bytes.iter().enumerate().any(|(at, &byte)| {
        (byte == b'\r' && bytes.get(at + 1) != Some(&b'\n'))
            || (byte == b'\n' && (at == 0 || bytes.get(at - 1) != Some(&b'\r')))
    })
}

#[tokio::test]
async fn queued_bytes_hold_no_bare_cr_or_lf() {
    let site = Site::new("webmail-compose-bare");
    site.mailbox(ME);
    let signed = site.sign_in(ME).await;
    for text in [
        "a\r.\r\nMAIL FROM:<x@example.com>\r\n",
        "a\n.\nMAIL FROM:<x@example.com>\n",
        "plain\rcr",
        "ok\r\n.\r\nstill body",
    ] {
        let reply = site
            .post(
                &signed,
                "/api/webmail/send",
                &json!({ "to": ["a@example.com"], "text": text }),
            )
            .await;
        assert_eq!(reply.status, 200, "{}", reply.body);
    }
    let bare: Vec<String> = site
        .queued()
        .iter()
        .filter(|(_, bytes)| has_bare_newline(bytes))
        .map(|(_, bytes)| {
            text(
                bytes
                    .rsplit(|&byte| byte == b'\n')
                    .nth(1)
                    .map_or(&[][..], |_| bytes),
            )
        })
        .collect();
    assert!(bare.is_empty(), "{bare:#?}");
}
