//! Webmail uploads and live updates (R9 10.4, D-252 to D-254), from the break-test of
//! 2026-12-05: the upload exception, slots, ids, names, sizes, and streams that report only
//! the user's own mail and end with the session or the server.

#![allow(clippy::expect_used)]

mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailadmin_auth::PasswordHasher;
use mailadmin_core::{Address, Secret};
use mailadmin_store::{Flags, NewMessage, Store, Upload};
use mailadmin_web::http::{
    Assets, Boundary, BoundaryLimits, ClientAddress, router, serve_connection,
};
use serde_json::{Value, json};
use support::{HOST, Reply, exchange_with};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

const ADMIN: &str = "admin.mail.example.org";
const PASSWORD: &str = "correct horse battery staple";
const MESSAGE: &str = "From: Ann <ann@example.net>\r\nTo: x@rsalehin24.me\r\n\
Subject: Hi\r\nMessage-ID: <hi@example.net>\r\n\r\nHello\r\n";

struct Site {
    app: axum::Router,
    store: Arc<Mutex<Store>>,
    stop: tokio::sync::watch::Sender<bool>,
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
            stop: parts.stop,
        }
    }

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
        let folders = store.folders(account).expect("folders");
        let inbox = folders
            .iter()
            .find(|folder| folder.name == "INBOX")
            .map(|folder| folder.id.0)
            .expect("inbox");
        store
            .deliver(
                mailadmin_store::FolderId(inbox),
                NewMessage {
                    bytes: MESSAGE.as_bytes(),
                    internal_date: 1_700_000_000,
                    flags: Flags::default(),
                },
            )
            .expect("deliver");
        account.0
    }

    async fn sign_in(&self, address: &str) -> Signed {
        let body = json!({ "email": address, "password": PASSWORD }).to_string();
        let request = format!(
            "POST /api/webmail/login HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\
             Origin: https://{HOST}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let reply = exchange_with(self.app.clone(), request.as_bytes()).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        let cookie = reply.header("set-cookie").expect("cookie");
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

    async fn call(&self, signed: &Signed, (method, path): (&str, &str), body: &Value) -> Reply {
        let body = body.to_string();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\
             Cookie: __Host-webmail={}\r\nX-CSRF-Token: {}\r\nOrigin: https://{HOST}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            signed.token,
            signed.csrf,
            body.len()
        );
        exchange_with(self.app.clone(), request.as_bytes()).await
    }

    async fn upload(&self, signed: &Signed, query: &str, body: &[u8]) -> Reply {
        let mut request = upload_head(signed, query, body.len()).into_bytes();
        request.extend_from_slice(body);
        exchange_with(self.app.clone(), &request).await
    }

    /// A connection that stays open: the client end.
    fn connect(&self) -> (DuplexStream, tokio::sync::watch::Sender<bool>) {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let (stop, stopping) = tokio::sync::watch::channel(false);
        let address = ClientAddress("192.0.2.9".parse().expect("ip"));
        tokio::spawn(serve_connection(
            server,
            (self.app.clone(), address),
            Duration::from_secs(600),
            stopping,
        ));
        (client, stop)
    }

    fn first_message(&self, account: i64) -> i64 {
        let store = self.store.lock().expect("store");
        let folders = store
            .folders(mailadmin_store::AccountId(account))
            .expect("folders");
        let inbox = folders
            .iter()
            .find(|folder| folder.name == "INBOX")
            .expect("inbox");
        store
            .folder_page(inbox.id, (0, 1))
            .expect("page")
            .items
            .first()
            .map(|listed| listed.id)
            .expect("message")
    }
}

fn upload_head(signed: &Signed, query: &str, length: usize) -> String {
    format!(
        "POST /api/webmail/uploads?{query} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\
         Cookie: __Host-webmail={}\r\nX-CSRF-Token: {}\r\nOrigin: https://{HOST}\r\n\
         Content-Type: application/octet-stream\r\nContent-Length: {length}\r\n\r\n",
        signed.token, signed.csrf
    )
}

fn id_of(reply: &Reply) -> i64 {
    assert_eq!(reply.status, 200, "{}", reply.body);
    reply
        .json()
        .pointer("/id")
        .and_then(Value::as_i64)
        .expect("id")
}

async fn read_until(stream: &mut DuplexStream, needle: &str) -> String {
    let mut seen = String::new();
    let mut buffer = [0_u8; 4096];
    while !seen.contains(needle) {
        let read = stream.read(&mut buffer).await.expect("read");
        assert!(read > 0, "the stream ended before {needle:?}: {seen}");
        seen.push_str(&String::from_utf8_lossy(
            buffer.get(..read).unwrap_or_default(),
        ));
    }
    seen
}

/// Whether `needle` arrives on `stream` within `wait`.
async fn arrives(stream: &mut DuplexStream, needle: &str, wait: Duration) -> bool {
    tokio::time::timeout(wait, read_until(stream, needle))
        .await
        .is_ok()
}

async fn message_attachments(site: &Site, signed: &Signed, id: i64) -> Vec<Value> {
    let request = format!(
        "GET /api/webmail/messages/{id} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\
         Cookie: __Host-webmail={}\r\n\r\n",
        signed.token
    );
    let reply = exchange_with(site.app.clone(), request.as_bytes()).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    reply
        .json()
        .pointer("/attachments")
        .and_then(Value::as_array)
        .cloned()
        .expect("attachments")
}

// ---- Uploads ----

/// Regression (break-test 2026-12-05). Before the fix, the upload slot is taken before the session is checked, so two unauthenticated
/// connections that send headers and trickle (or never send) the body block every user's
/// uploads for the 5 min timeout, again and again.
#[tokio::test]
async fn unauthenticated_slow_bodies_do_not_block_uploads() {
    let site = Site::new("webmail-uploads-upload-slots-unauthenticated");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let mut held = Vec::new();
    for _ in 0..2 {
        let (mut client, stop) = site.connect();
        // No cookie, no CSRF, no Origin, no type: a GET with a body announced.
        let head = format!(
            "GET /api/webmail/uploads HTTP/1.1\r\nHost: {HOST}\r\nContent-Length: 1000000\r\n\r\nx"
        );
        client.write_all(head.as_bytes()).await.expect("write");
        held.push((client, stop));
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let reply = site.upload(&signed, "name=a.txt", b"hello").await;
    assert_eq!(
        reply.status, 200,
        "a signed-in upload is refused while strangers hold the slots: {} {}",
        reply.status, reply.body
    );
}

/// Failing uploads (refused type, too large while arriving, client gone) free their slot.
#[tokio::test]
async fn failed_uploads_free_their_slot() {
    let site = Site::new("webmail-uploads-upload-slot-leak");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    // 1: a bad type, refused in the handler.
    site.upload(&signed, "type=nonsense", b"x")
        .await
        .assert_error(400, "invalid_upload_type");
    // 2: a chunked body that grows past the limit while arriving.
    let (mut client, _stop) = site.connect();
    let head = upload_head(&signed, "name=a", 0)
        .replace("Content-Length: 0", "Transfer-Encoding: chunked");
    client.write_all(head.as_bytes()).await.expect("head");
    let chunk = vec![b'a'; 1024 * 1024];
    let mut ended = false;
    for _ in 0..20 {
        let framed = [format!("{:x}\r\n", chunk.len()).as_bytes(), &chunk, b"\r\n"].concat();
        if client.write_all(&framed).await.is_err() {
            ended = true;
            break;
        }
    }
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut answer)).await;
    assert!(
        ended || String::from_utf8_lossy(&answer).contains("413"),
        "{}",
        String::from_utf8_lossy(&answer)
    );
    drop(client);
    // 3: the client goes away mid-body.
    let (mut client, stop) = site.connect();
    let head = upload_head(&signed, "name=b", 1000);
    client.write_all(head.as_bytes()).await.expect("head");
    client.write_all(b"partial").await.expect("part");
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(client);
    drop(stop);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let id = id_of(&site.upload(&signed, "name=ok.txt", b"fine").await);
    assert!(id > 0);
}

/// Path, method and name variations never get the upload exception.
#[tokio::test]
async fn variations_do_not_slip_past_the_exception() {
    let site = Site::new("webmail-uploads-upload-paths");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let base = upload_head(&signed, "name=a", 1);
    for (from, to) in [
        ("POST /api/webmail/uploads?", "POST /api/webmail/uploads/?"),
        ("POST /api/webmail/uploads?", "POST //api/webmail/uploads?"),
        ("POST /api/webmail/uploads?", "POST /api/webmail/%75ploads?"),
        ("POST /api/webmail/uploads?", "POST /api/webmail/send?"),
        ("POST /api/webmail/uploads?", "PUT /api/webmail/uploads?"),
    ] {
        let request = format!("{}x", base.replacen(from, to, 1));
        let reply = exchange_with(site.app.clone(), request.as_bytes()).await;
        assert_ne!(reply.status, 200, "{to}: {}", reply.body);
        assert!(
            [404, 405, 415, 503].contains(&reply.status),
            "{to}: {} {}",
            reply.status,
            reply.body
        );
    }
    // A large body on a JSON route is still 64 KiB.
    let big = format!(
        "POST /api/webmail/send HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\
         Cookie: __Host-webmail={}\r\nX-CSRF-Token: {}\r\nOrigin: https://{HOST}\r\n\
         Content-Type: application/json\r\nContent-Length: 70000\r\n\r\n",
        signed.token, signed.csrf
    );
    exchange_with(site.app.clone(), big.as_bytes())
        .await
        .assert_error(413, "body_limit_exceeded");
}

/// Regression (break-test 2026-12-05). Before the fix, one upload listed many times in `attachments` is attached that many times: a
/// 64 KiB request can name an 18 MiB upload thousands of times, and the whole message is
/// built in memory before any size check.
#[tokio::test]
async fn an_upload_is_attached_at_most_once() {
    let site = Site::new("webmail-uploads-upload-duplicates");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let id = id_of(
        &site
            .upload(&signed, "name=a.txt&type=text/plain", b"abc")
            .await,
    );
    let reply = site
        .call(
            &signed,
            ("POST", "/api/webmail/drafts"),
            &json!({ "text": "x", "attachments": [id, id, id, id, id] }),
        )
        .await;
    if reply.status == 200 {
        let draft = id_of(&reply);
        let attachments = message_attachments(&site, &signed, draft).await;
        assert_eq!(
            attachments.len(),
            1,
            "one upload became {} attachments",
            attachments.len()
        );
    }
}

/// Another account's upload, a used one and a negative id are all `404`.
#[tokio::test]
async fn foreign_used_and_negative_upload_ids_are_refused() {
    let site = Site::new("webmail-uploads-upload-ids");
    site.mailbox("mail@rsalehin24.me");
    site.mailbox("other@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let other = site.sign_in("other@rsalehin24.me").await;
    let theirs = id_of(&site.upload(&other, "name=t", b"theirs").await);
    for ids in [json!([theirs]), json!([-1]), json!([i64::MAX])] {
        site.call(
            &signed,
            ("POST", "/api/webmail/drafts"),
            &json!({ "text": "x", "attachments": ids }),
        )
        .await
        .assert_error(404, "not_found");
    }
    let mine = id_of(&site.upload(&signed, "name=m", b"mine").await);
    let first = site
        .call(
            &signed,
            ("POST", "/api/webmail/drafts"),
            &json!({ "attachments": [mine] }),
        )
        .await;
    id_of(&first);
    site.call(
        &signed,
        ("POST", "/api/webmail/drafts"),
        &json!({ "attachments": [mine] }),
    )
    .await
    .assert_error(404, "not_found");
    // The other account's upload is untouched by a refused use.
    id_of(
        &site
            .call(
                &other,
                ("POST", "/api/webmail/drafts"),
                &json!({ "attachments": [theirs] }),
            )
            .await,
    );
}

/// Duplicate and out-of-range `draft_attachments` keep each file once and ignore the rest.
#[tokio::test]
async fn draft_places_are_kept_once() {
    let site = Site::new("webmail-uploads-draft-places");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let first = id_of(&site.upload(&signed, "name=a.txt", b"a").await);
    let second = id_of(&site.upload(&signed, "name=b.txt", b"b").await);
    let draft = id_of(
        &site
            .call(
                &signed,
                ("POST", "/api/webmail/drafts"),
                &json!({ "attachments": [first, second] }),
            )
            .await,
    );
    let kept = id_of(
        &site
            .call(
                &signed,
                ("POST", "/api/webmail/drafts"),
                &json!({ "draft": draft, "draft_attachments": [0, 0, 0, 99, 1] }),
            )
            .await,
    );
    let names: Vec<String> = message_attachments(&site, &signed, kept)
        .await
        .iter()
        .filter_map(|attachment| attachment.pointer("/name").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    assert_eq!(names, ["a.txt", "b.txt"]);
}

/// Odd names come back as given (on one line); no header can be injected.
#[tokio::test]
async fn odd_names_round_trip_without_injection() {
    let site = Site::new("webmail-uploads-upload-names");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let long = "\u{00e9}".repeat(400);
    let cases = [
        (
            "a%22%3B%20filename%3D%22evil.exe",
            "a\"; filename=\"evil.exe",
        ),
        (
            "x%0D%0ABcc%3A%20victim%40example.org",
            "x  Bcc: victim@example.org",
        ),
        ("%E2%80%AEfdp.exe", "\u{202e}fdp.exe"),
        ("", "attachment"),
        ("%20%20", "attachment"),
    ];
    let mut ids = Vec::new();
    for (query, _) in &cases {
        ids.push(id_of(
            &site.upload(&signed, &format!("name={query}"), b"z").await,
        ));
    }
    let encoded: String = long.bytes().map(|byte| format!("%{byte:02X}")).collect();
    ids.push(id_of(
        &site.upload(&signed, &format!("name={encoded}"), b"").await,
    ));
    let draft = id_of(
        &site
            .call(
                &signed,
                ("POST", "/api/webmail/drafts"),
                &json!({ "to": ["a@example.org"], "attachments": ids }),
            )
            .await,
    );
    let names: Vec<String> = message_attachments(&site, &signed, draft)
        .await
        .iter()
        .filter_map(|attachment| attachment.pointer("/name").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    let mut expected: Vec<String> = cases.iter().map(|(_, name)| (*name).to_owned()).collect();
    expected.push("\u{00e9}".repeat(255));
    assert_eq!(names, expected);
    let store = site.store.lock().expect("store");
    let (_, folder, uid) = store.message_place(draft).expect("read").expect("draft");
    let raw = String::from_utf8(store.read(folder, uid).expect("bytes")).expect("text");
    assert!(!raw.lines().any(|line| line.starts_with("Bcc:")), "{raw}");
    assert!(raw.lines().all(|line| line.len() <= 998));
}

/// Regression (break-test 2026-12-05). Before the fix, the handler's `Bytes` extractor keeps axum's default 2 MiB body limit, so any
/// upload over 2 MiB is refused with a plain-text 413 despite the 18 MiB `UPLOAD_LIMIT`.
#[tokio::test]
async fn an_upload_of_three_mebibytes_is_taken() {
    let site = Site::new("webmail-uploads-upload-three-mib");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    id_of(&site.upload(&signed, "name=empty", b"").await);
    let reply = site
        .upload(&signed, "name=big", &vec![b'q'; 3 * 1024 * 1024])
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
}

/// The per-account total is checked: 9 + 9 MiB fits, one more byte does not (after the
/// 2 MiB finding is fixed).
#[tokio::test]
async fn the_account_total_holds() {
    let site = Site::new("webmail-uploads-upload-total");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let nine = vec![b'q'; 9 * 1024 * 1024];
    id_of(&site.upload(&signed, "name=one", &nine).await);
    id_of(&site.upload(&signed, "name=two", &nine).await);
    site.upload(&signed, "name=three", b"x")
        .await
        .assert_error(413, "uploads_too_large");
}

/// Clearing day-old uploads leaves other accounts' fresh ones.
#[tokio::test]
async fn clearing_old_uploads_keeps_fresh_ones() {
    let site = Site::new("webmail-uploads-upload-clearing");
    site.mailbox("mail@rsalehin24.me");
    let other_account = site.mailbox("other@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let other = site.sign_in("other@rsalehin24.me").await;
    let fresh = id_of(&site.upload(&other, "name=fresh", b"f").await);
    let stale = site
        .store
        .lock()
        .expect("store")
        .save_upload(
            mailadmin_store::AccountId(other_account),
            &Upload {
                name: "stale".to_owned(),
                content_type: "text/plain".to_owned(),
                bytes: b"s".to_vec(),
            },
            1,
        )
        .expect("stale");
    id_of(&site.upload(&signed, "name=mine", b"m").await);
    let store = site.store.lock().expect("store");
    let account = mailadmin_store::AccountId(other_account);
    assert!(store.upload(account, fresh).is_ok());
    assert!(store.upload(account, stale).is_err());
}

// ---- Live updates ----

async fn open_events(
    site: &Site,
    signed: &Signed,
) -> (DuplexStream, tokio::sync::watch::Sender<bool>) {
    let (mut client, stop) = site.connect();
    let request = format!(
        "GET /api/webmail/events HTTP/1.1\r\nHost: {HOST}\r\nCookie: __Host-webmail={}\r\n\r\n",
        signed.token
    );
    client.write_all(request.as_bytes()).await.expect("write");
    assert!(arrives(&mut client, "retry:", Duration::from_secs(5)).await);
    (client, stop)
}

async fn flag_first(site: &Site, signed: &Signed, account: i64) {
    let id = site.first_message(account);
    let reply = site
        .call(
            signed,
            ("PATCH", &format!("/api/webmail/messages/{id}")),
            &json!({ "seen": true }),
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
}

/// Regression (break-test 2026-12-05). Before the fix, the change signal is the whole server's, so a user's stream says
/// `changed` when another account's mail changes (activity timing of other mailboxes).
#[tokio::test]
async fn a_stream_does_not_report_other_accounts_changes() {
    let site = Site::new("webmail-uploads-events-cross-account");
    site.mailbox("mail@rsalehin24.me");
    let other_account = site.mailbox("other@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let other = site.sign_in("other@rsalehin24.me").await;
    let (mut stream, _stop) = open_events(&site, &signed).await;
    flag_first(&site, &other, other_account).await;
    assert!(
        !arrives(&mut stream, "event: changed", Duration::from_secs(1)).await,
        "the stream reported another account's change"
    );
}

/// Regression (break-test 2026-12-05). Before the fix, a stream opened before logout keeps reporting changes for up to 10 min.
#[tokio::test]
async fn a_stream_ends_at_logout() {
    let site = Site::new("webmail-uploads-events-logout");
    let account = site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let (mut stream, _stop) = open_events(&site, &signed).await;
    let second = site.sign_in("mail@rsalehin24.me").await;
    let reply = site
        .call(&signed, ("POST", "/api/webmail/logout"), &json!({}))
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    flag_first(&site, &second, account).await;
    assert!(
        !arrives(&mut stream, "event: changed", Duration::from_secs(1)).await,
        "a signed-out stream still reports changes"
    );
}

/// Streams do not hold request slots: more than 32 streams leave requests working.
#[tokio::test]
async fn many_streams_leave_requests_working() {
    let site = Site::new("webmail-uploads-events-many");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let mut streams = Vec::new();
    for _ in 0..40 {
        streams.push(open_events(&site, &signed).await);
    }
    let reply = site.upload(&signed, "name=x", b"x").await;
    assert_eq!(reply.status, 200, "{}", reply.body);
}

/// Regression (break-test 2026-12-05). Before the fix, at shutdown the connection waits for the stream, which lasts its full
/// 10 min, so the server's drain always runs to its timeout while a webmail page is open.
#[tokio::test]
async fn a_stream_ends_when_the_server_stops() {
    let site = Site::new("webmail-uploads-events-shutdown");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let (mut client, server) = tokio::io::duplex(64 * 1024);
    // As in `serve`: one stop signal for the connection and the webmail's streams.
    let stopping = site.stop.subscribe();
    let address = ClientAddress("192.0.2.9".parse().expect("ip"));
    let connection = tokio::spawn(serve_connection(
        server,
        (site.app.clone(), address),
        Duration::from_secs(600),
        stopping,
    ));
    let request = format!(
        "GET /api/webmail/events HTTP/1.1\r\nHost: {HOST}\r\nCookie: __Host-webmail={}\r\n\r\n",
        signed.token
    );
    client.write_all(request.as_bytes()).await.expect("write");
    assert!(arrives(&mut client, "retry:", Duration::from_secs(5)).await);
    site.stop.send_replace(true);
    let ended = tokio::time::timeout(Duration::from_secs(3), connection).await;
    assert!(
        ended.is_ok(),
        "the connection outlived the shutdown request"
    );
}
