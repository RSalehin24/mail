//! Webmail routes (R9 10.4): sign-in with the mailbox password, folders, lists, messages,
//! the sandboxed HTML body, attachments, flags, moves, deletes and labels, each held to the
//! signed-in account, and only by the webmail's name.

#![allow(clippy::expect_used)]

mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};

use mailadmin_auth::PasswordHasher;
use mailadmin_core::{Address, Secret};
use mailadmin_store::{Flags, NewMessage, Store};
use mailadmin_web::http::{Assets, Boundary, BoundaryLimits, router};
use serde_json::{Value, json};
use support::{HOST, Reply, exchange_with};

const ADMIN: &str = "admin.mail.example.org";
const PASSWORD: &str = "correct horse battery staple";
const MESSAGE: &str = "From: Ann <ann@example.net>\r\n\
To: mail@rsalehin24.me\r\n\
Subject: Quarterly invoice\r\n\
Message-ID: <invoice@example.net>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=outer\r\n\
\r\n\
--outer\r\n\
Content-Type: multipart/alternative; boundary=inner\r\n\
\r\n\
--inner\r\n\
Content-Type: text/plain\r\n\
\r\n\
Please find the invoice attached.\r\n\
--inner\r\n\
Content-Type: text/html\r\n\
\r\n\
<p>Please find the <b>invoice</b> attached.</p><script>alert(1)</script>\r\n\
--inner--\r\n\
--outer\r\n\
Content-Type: application/pdf\r\n\
Content-Disposition: attachment; filename=\"invoice 1.pdf\"\r\n\
\r\n\
%PDF-1.4 fake\r\n\
--outer--\r\n";

struct Site {
    app: axum::Router,
    store: Arc<Mutex<Store>>,
    mailboxes: mailadmin_web::mailboxes::Mailboxes,
}

impl Site {
    fn new(name: &str) -> Self {
        let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("directory");
        let parts = support::parts(&directory, Assets::empty());
        let mailboxes = parts.dashboard.mailboxes.clone();
        let app = router(
            Boundary::named(ADMIN, HOST, BoundaryLimits::default()),
            parts.dashboard,
        );
        Self {
            app,
            store: parts.store,
            mailboxes,
        }
    }

    /// A mailbox with the test password; returns its inbox, trash and own folder ids.
    fn mailbox(&self, address: &str) -> (i64, i64) {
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
        let id = |special: Option<&str>, name: &str| {
            folders
                .iter()
                .find(|folder| folder.special_use.as_deref() == special && folder.name == name)
                .map(|folder| folder.id.0)
                .expect("folder")
        };
        (id(None, "INBOX"), id(Some("\\Trash"), "Trash"))
    }

    /// The id of the account's folder of `special` use (`\\Sent`, `\\Drafts`).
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

    /// A stored message as text, and its flags.
    fn raw(&self, id: i64) -> (String, Flags) {
        let store = self.store.lock().expect("store");
        let (_, folder, uid) = store.message_place(id).expect("read").expect("message");
        let bytes = store.read(folder, uid).expect("bytes");
        let flags = store
            .message(folder, uid)
            .expect("read")
            .expect("message")
            .flags;
        (String::from_utf8(bytes).expect("text"), flags)
    }

    /// The recipients waiting in the outbound queue.
    fn queued(&self) -> Vec<String> {
        let mut store = self.store.lock().expect("store");
        let due = store.due_outbound(i64::MAX - 1, 50).expect("due").rows;
        due.iter()
            .map(|row| row.recipient.as_str().to_owned())
            .collect()
    }

    fn deliver(&self, folder: i64, bytes: &str) {
        self.store
            .lock()
            .expect("store")
            .deliver(
                mailadmin_store::FolderId(folder),
                NewMessage {
                    bytes: bytes.as_bytes(),
                    internal_date: 1_700_000_000,
                    flags: Flags::default(),
                },
            )
            .expect("deliver");
    }

    async fn send(&self, request: &Request<'_>) -> Reply {
        exchange_with(self.app.clone(), request.raw().as_bytes()).await
    }

    async fn sign_in(&self, address: &str) -> Signed {
        let reply = self
            .send(&Request::new(
                "POST",
                "/api/webmail/login",
                Some(json!({ "email": address, "password": PASSWORD })),
            ))
            .await;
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

    async fn call(&self, signed: &Signed, method: &str, path: &str, body: Option<Value>) -> Reply {
        self.send(&Request::new(method, path, body).signed(signed))
            .await
    }
}

struct Signed {
    token: String,
    csrf: String,
}

struct Request<'a> {
    method: &'a str,
    path: &'a str,
    host: &'a str,
    body: Option<Value>,
    cookie: Option<String>,
    csrf: Option<String>,
}

impl<'a> Request<'a> {
    fn new(method: &'a str, path: &'a str, body: Option<Value>) -> Self {
        Self {
            method,
            path,
            host: HOST,
            body,
            cookie: None,
            csrf: None,
        }
    }

    fn signed(mut self, signed: &Signed) -> Self {
        self.cookie = Some(signed.token.clone());
        self.csrf = Some(signed.csrf.clone());
        self
    }

    fn raw(&self) -> String {
        let mut head = format!(
            "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
            self.method, self.path, self.host
        );
        if let Some(cookie) = &self.cookie {
            head.push_str(&format!("Cookie: __Host-webmail={cookie}\r\n"));
        }
        let body = self.body.as_ref().map(Value::to_string).unwrap_or_default();
        if self.method != "GET" {
            head.push_str(&format!(
                "Origin: https://{}\r\nContent-Type: application/json\r\n",
                self.host
            ));
            if let Some(csrf) = &self.csrf {
                head.push_str(&format!("X-CSRF-Token: {csrf}\r\n"));
            }
        }
        format!("{head}Content-Length: {}\r\n\r\n{body}", body.len())
    }
}

fn first_id(reply: &Reply) -> i64 {
    reply
        .json()
        .pointer("/items/0/id")
        .and_then(Value::as_i64)
        .expect("id")
}

#[tokio::test]
async fn a_mailbox_user_signs_in_reads_a_message_and_signs_out() {
    let site = Site::new("webmail-read");
    let (inbox, _) = site.mailbox("mail@rsalehin24.me");
    site.deliver(inbox, MESSAGE);

    let wrong = site
        .send(&Request::new(
            "POST",
            "/api/webmail/login",
            Some(json!({ "email": "mail@rsalehin24.me", "password": "wrong" })),
        ))
        .await;
    wrong.assert_error(401, "authentication_failed");
    let signed = site.sign_in("mail@rsalehin24.me").await;

    let session = site
        .call(&signed, "GET", "/api/webmail/session", None)
        .await;
    assert_eq!(session.json()["address"], "mail@rsalehin24.me");
    let mailbox = site
        .call(&signed, "GET", "/api/webmail/mailbox", None)
        .await;
    let folders = mailbox.json()["folders"].clone();
    let listed_inbox = folders
        .as_array()
        .expect("folders")
        .iter()
        .find(|folder| folder["id"] == inbox)
        .expect("inbox")
        .clone();
    assert_eq!(
        (
            listed_inbox["unread"].as_i64(),
            listed_inbox["total"].as_i64()
        ),
        (Some(1), Some(1))
    );

    let list = site
        .call(
            &signed,
            "GET",
            &format!("/api/webmail/messages?folder={inbox}"),
            None,
        )
        .await;
    assert_eq!(list.status, 200, "{}", list.body);
    let item = &list.json()["items"][0];
    assert_eq!(item["subject"], "Quarterly invoice");
    assert_eq!(item["from"]["address"], "ann@example.net");
    assert_eq!(item["attachments"], true);
    let id = first_id(&list);

    let message = site
        .call(&signed, "GET", &format!("/api/webmail/messages/{id}"), None)
        .await
        .json();
    assert!(
        message["text"]
            .as_str()
            .expect("text")
            .contains("invoice attached")
    );
    assert_eq!(message["has_html"], true);
    assert_eq!(message["attachments"][0]["name"], "invoice 1.pdf");
    assert_eq!(message["seen"], false);

    let html = site
        .call(
            &signed,
            "GET",
            &format!("/api/webmail/messages/{id}/html"),
            None,
        )
        .await;
    assert_eq!(html.status, 200);
    assert!(html.body.contains("<b>invoice</b>"));
    let policy = html.header("content-security-policy").expect("policy");
    assert!(
        policy.starts_with("sandbox;") && policy.contains("img-src data:;"),
        "{policy}"
    );
    assert!(!policy.contains("https:"), "{policy}");
    assert_eq!(html.header("x-frame-options"), Some("SAMEORIGIN"));
    assert!(
        html.header("content-type")
            .expect("type")
            .starts_with("text/html")
    );
    let with_images = site
        .call(
            &signed,
            "GET",
            &format!("/api/webmail/messages/{id}/html?images=true"),
            None,
        )
        .await;
    let policy = with_images
        .header("content-security-policy")
        .expect("policy");
    assert!(policy.contains("img-src data: https:;"), "{policy}");

    let file = site
        .call(
            &signed,
            "GET",
            &format!("/api/webmail/messages/{id}/attachments/0"),
            None,
        )
        .await;
    assert_eq!(file.status, 200);
    assert_eq!(file.body.trim_end(), "%PDF-1.4 fake");
    assert_eq!(
        file.header("content-disposition"),
        Some("attachment; filename*=UTF-8''invoice%201.pdf")
    );
    assert_eq!(
        file.header("content-type"),
        Some("application/octet-stream")
    );
    assert_eq!(file.header("x-content-type-options"), Some("nosniff"));
    site.call(
        &signed,
        "GET",
        &format!("/api/webmail/messages/{id}/attachments/1"),
        None,
    )
    .await
    .assert_error(404, "not_found");

    let out = site
        .call(&signed, "POST", "/api/webmail/logout", Some(json!({})))
        .await;
    assert_eq!(out.status, 200, "{}", out.body);
    site.call(&signed, "GET", "/api/webmail/session", None)
        .await
        .assert_error(401, "authentication_required");
}

#[tokio::test]
async fn flags_moves_deletes_labels_and_search_change_the_users_mail() {
    let site = Site::new("webmail-change");
    let (inbox, trash) = site.mailbox("mail@rsalehin24.me");
    site.deliver(inbox, MESSAGE);
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let list = site
        .call(
            &signed,
            "GET",
            &format!("/api/webmail/messages?folder={inbox}"),
            None,
        )
        .await;
    let id = first_id(&list);
    let path = format!("/api/webmail/messages/{id}");

    let flagged = site
        .call(
            &signed,
            "PATCH",
            &path,
            Some(json!({ "seen": true, "starred": true })),
        )
        .await;
    assert_eq!(flagged.status, 200, "{}", flagged.body);
    let read = site.call(&signed, "GET", &path, None).await.json();
    assert_eq!(
        (read["seen"].clone(), read["starred"].clone()),
        (json!(true), json!(true))
    );

    let found = site
        .call(&signed, "GET", "/api/webmail/messages?q=invoice", None)
        .await;
    assert_eq!(found.json()["total"], 1, "{}", found.body);
    site.call(&signed, "GET", "/api/webmail/messages?folder=1&q=x", None)
        .await
        .assert_error(422, "invalid_request");
    site.call(
        &signed,
        "GET",
        &format!("/api/webmail/messages?folder={inbox}&limit=0"),
        None,
    )
    .await
    .assert_error(400, "invalid_page");

    let label = site
        .call(
            &signed,
            "POST",
            "/api/webmail/labels",
            Some(json!({ "name": "Clients" })),
        )
        .await;
    assert_eq!(label.status, 200, "{}", label.body);
    let label = label.json()["id"].as_i64().expect("label");
    site.call(
        &signed,
        "POST",
        "/api/webmail/labels",
        Some(json!({ "name": "Clients" })),
    )
    .await
    .assert_error(409, "label_exists");
    site.call(
        &signed,
        "POST",
        "/api/webmail/labels",
        Some(json!({ "name": "two words" })),
    )
    .await
    .assert_error(400, "invalid_label");
    let on = site
        .call(
            &signed,
            "PUT",
            &format!("{path}/labels/{label}"),
            Some(json!({})),
        )
        .await;
    assert_eq!(on.status, 200, "{}", on.body);
    let labeled = site
        .call(
            &signed,
            "GET",
            &format!("/api/webmail/messages?label={label}"),
            None,
        )
        .await;
    assert_eq!(first_id(&labeled), id);
    let renamed = site
        .call(
            &signed,
            "PATCH",
            &format!("/api/webmail/labels/{label}"),
            Some(json!({ "name": "Customers" })),
        )
        .await;
    assert_eq!(renamed.status, 200, "{}", renamed.body);
    let read = site.call(&signed, "GET", &path, None).await.json();
    assert_eq!(read["labels"], json!([label]));

    let deleted = site.call(&signed, "DELETE", &path, Some(json!({}))).await;
    assert_eq!(deleted.status, 200, "{}", deleted.body);
    let in_trash = site
        .call(
            &signed,
            "GET",
            &format!("/api/webmail/messages?folder={trash}"),
            None,
        )
        .await;
    assert_eq!(in_trash.json()["total"], 1, "{}", in_trash.body);
    let moved = site
        .call(
            &signed,
            "POST",
            &format!("{path}/move"),
            Some(json!({ "folder": inbox })),
        )
        .await;
    assert_eq!(moved.status, 200, "{}", moved.body);
    site.call(&signed, "DELETE", &path, Some(json!({}))).await;
    site.call(&signed, "DELETE", &path, Some(json!({}))).await;
    site.call(&signed, "GET", &path, None)
        .await
        .assert_error(404, "not_found");
}

#[tokio::test]
async fn one_user_cannot_reach_anothers_mail() {
    let site = Site::new("webmail-isolation");
    let (inbox, _) = site.mailbox("mail@rsalehin24.me");
    let (other_inbox, _) = site.mailbox("other@rsalehin24.me");
    site.deliver(inbox, MESSAGE);
    let owner = site.sign_in("mail@rsalehin24.me").await;
    let other = site.sign_in("other@rsalehin24.me").await;
    let list = site
        .call(
            &owner,
            "GET",
            &format!("/api/webmail/messages?folder={inbox}"),
            None,
        )
        .await;
    let id = first_id(&list);
    let path = format!("/api/webmail/messages/{id}");

    for (method, path, body) in [
        ("GET", format!("/api/webmail/messages?folder={inbox}"), None),
        ("GET", path.clone(), None),
        ("GET", format!("{path}/html"), None),
        ("GET", format!("{path}/attachments/0"), None),
        ("PATCH", path.clone(), Some(json!({ "seen": true }))),
        (
            "POST",
            format!("{path}/move"),
            Some(json!({ "folder": other_inbox })),
        ),
        ("DELETE", path.clone(), Some(json!({}))),
    ] {
        site.call(&other, method, &path, body)
            .await
            .assert_error(404, "not_found");
    }
    // Nor move one's own message into another's folder.
    site.call(
        &owner,
        "POST",
        &format!("{path}/move"),
        Some(json!({ "folder": other_inbox })),
    )
    .await
    .assert_error(404, "not_found");
    let label = site
        .call(
            &owner,
            "POST",
            "/api/webmail/labels",
            Some(json!({ "name": "Mine" })),
        )
        .await
        .json()["id"]
        .as_i64()
        .expect("label");
    site.call(
        &other,
        "DELETE",
        &format!("/api/webmail/labels/{label}"),
        Some(json!({})),
    )
    .await
    .assert_error(404, "not_found");
    let untouched = site.call(&owner, "GET", &path, None).await.json();
    assert_eq!(untouched["seen"], false);
}

#[tokio::test]
async fn changes_need_the_csrf_token_and_the_webmail_lives_only_on_its_name() {
    let site = Site::new("webmail-boundary");
    let (inbox, _) = site.mailbox("mail@rsalehin24.me");
    site.deliver(inbox, MESSAGE);
    let signed = site.sign_in("mail@rsalehin24.me").await;

    site.send(&Request::new("GET", "/api/webmail/mailbox", None))
        .await
        .assert_error(401, "authentication_required");
    let mut forged =
        Request::new("POST", "/api/webmail/labels", Some(json!({ "name": "X" }))).signed(&signed);
    forged.csrf = Some("not-the-token".to_owned());
    site.send(&forged)
        .await
        .assert_error(403, "invalid_csrf_token");

    let mut by_dashboard = Request::new("GET", "/api/webmail/session", None).signed(&signed);
    by_dashboard.host = ADMIN;
    site.send(&by_dashboard)
        .await
        .assert_error(404, "api_not_found");
    let mut dashboard_api = Request::new("GET", "/api/status", None);
    dashboard_api.host = HOST;
    site.send(&dashboard_api)
        .await
        .assert_error(404, "api_not_found");
    // The dashboard keeps its own framing and policy.
    let mut health = Request::new("GET", "/api/health", None);
    health.host = ADMIN;
    let health = site.send(&health).await;
    assert_eq!(health.header("x-frame-options"), Some("DENY"));
}

async fn ids_in(site: &Site, signed: &Signed, folder: i64) -> Vec<i64> {
    let list = site
        .call(
            signed,
            "GET",
            &format!("/api/webmail/messages?folder={folder}"),
            None,
        )
        .await
        .json();
    list.pointer("/items")
        .and_then(Value::as_array)
        .expect("items")
        .iter()
        .filter_map(|item| item.pointer("/id").and_then(Value::as_i64))
        .collect()
}

#[tokio::test]
async fn a_message_is_sent_through_submission_with_its_copy_in_sent() {
    let site = Site::new("webmail-send");
    site.mailbox("mail@rsalehin24.me");
    let (colleague_inbox, _) = site.mailbox("colleague@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let sent = site
        .call(
            &signed,
            "POST",
            "/api/webmail/send",
            Some(json!({
                "to": ["friend@example.com"],
                "cc": ["colleague@rsalehin24.me"],
                "bcc": ["secret@example.net"],
                "subject": "Plans\r\nBcc: injected@example.org",
                "text": "See you at noon.",
            })),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.body);
    let copy = sent
        .json()
        .pointer("/copy")
        .and_then(Value::as_i64)
        .expect("copy");

    let mut queued = site.queued();
    queued.sort();
    assert_eq!(queued, ["friend@example.com", "secret@example.net"]);
    let colleague = {
        let store = site.store.lock().expect("store");
        let page = store
            .folder_page(mailadmin_store::FolderId(colleague_inbox), (0, 10))
            .expect("page");
        page.items.first().expect("delivered").id
    };
    let (colleague, _) = site.raw(colleague);
    assert!(!colleague.contains("secret@example.net"), "{colleague}");
    assert!(!colleague.contains("\r\nBcc: injected"), "{colleague}");
    assert!(colleague.contains("See you at noon."));

    let sent_folder = site.special("mail@rsalehin24.me", "\\Sent");
    assert_eq!(ids_in(&site, &signed, sent_folder).await, [copy]);
    let (kept, flags) = site.raw(copy);
    assert!(kept.contains("Bcc: <secret@example.net>"), "{kept}");
    assert!(flags.contains(Flags::SEEN));
    let message_id = kept
        .lines()
        .find_map(|line| line.strip_prefix("Message-ID: "))
        .expect("id");
    assert!(
        colleague.contains(message_id),
        "the same message: {message_id}"
    );
}

#[tokio::test]
async fn replies_thread_forwards_carry_attachments_and_refusals_are_named() {
    let site = Site::new("webmail-reply");
    let (inbox, _) = site.mailbox("mail@rsalehin24.me");
    site.mailbox("other@rsalehin24.me");
    site.deliver(inbox, MESSAGE);
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let original = *ids_in(&site, &signed, inbox)
        .await
        .first()
        .expect("original");
    let reply = site
        .call(
            &signed,
            "POST",
            "/api/webmail/send",
            Some(
                json!({ "to": ["ann@example.net"], "subject": "Re: Quarterly invoice",
                         "text": "Thanks.", "in_reply_to": original }),
            ),
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let copy = reply
        .json()
        .pointer("/copy")
        .and_then(Value::as_i64)
        .expect("copy");
    let (kept, _) = site.raw(copy);
    assert!(
        kept.contains("In-Reply-To: <invoice@example.net>"),
        "{kept}"
    );
    assert!(kept.contains("References: <invoice@example.net>"), "{kept}");
    assert!(site.raw(original).1.contains(Flags::ANSWERED));

    let forward = site
        .call(
            &signed,
            "POST",
            "/api/webmail/send",
            Some(
                json!({ "to": ["bob@example.org"], "subject": "Fwd: Quarterly invoice",
                         "text": "Forwarding.", "forward": original }),
            ),
        )
        .await;
    let copy = forward
        .json()
        .pointer("/copy")
        .and_then(Value::as_i64)
        .expect("copy");
    let message = site
        .call(
            &signed,
            "GET",
            &format!("/api/webmail/messages/{copy}"),
            None,
        )
        .await
        .json();
    assert_eq!(
        message
            .pointer("/attachments/0/name")
            .and_then(Value::as_str),
        Some("invoice 1.pdf")
    );

    for (body, status, code) in [
        (json!({ "text": "nobody" }), 422, "no_recipients"),
        (
            json!({ "to": ["not an address"] }),
            400,
            "invalid_recipient",
        ),
        (
            json!({ "to": ["missing@rsalehin24.me"] }),
            422,
            "recipient_refused",
        ),
        (
            json!({ "to": ["a@example.org"], "unknown": 1 }),
            422,
            "invalid_request",
        ),
    ] {
        site.call(&signed, "POST", "/api/webmail/send", Some(body))
            .await
            .assert_error(status, code);
    }
    // Another user's message can be neither answered nor forwarded.
    let other = site.sign_in("other@rsalehin24.me").await;
    for field in ["in_reply_to", "forward"] {
        let mut body = json!({ "to": ["a@example.org"] });
        if let Some(fields) = body.as_object_mut() {
            fields.insert(field.to_owned(), json!(original));
        }
        site.call(&other, "POST", "/api/webmail/send", Some(body))
            .await
            .assert_error(404, "not_found");
    }
}

#[tokio::test]
async fn drafts_are_kept_replaced_and_removed_once_sent() {
    let site = Site::new("webmail-drafts");
    site.mailbox("mail@rsalehin24.me");
    site.mailbox("other@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let drafts = site.special("mail@rsalehin24.me", "\\Drafts");
    let first = site
        .call(
            &signed,
            "POST",
            "/api/webmail/drafts",
            Some(json!({ "bcc": ["hidden@example.org"], "subject": "Draft", "text": "v1" })),
        )
        .await;
    assert_eq!(first.status, 200, "{}", first.body);
    let first = first
        .json()
        .pointer("/id")
        .and_then(Value::as_i64)
        .expect("id");
    let read = site
        .call(
            &signed,
            "GET",
            &format!("/api/webmail/messages/{first}"),
            None,
        )
        .await
        .json();
    assert_eq!(
        read.pointer("/bcc/0/address").and_then(Value::as_str),
        Some("hidden@example.org")
    );
    assert!(site.raw(first).1.contains(Flags::DRAFT));

    let second = site
        .call(
            &signed,
            "POST",
            "/api/webmail/drafts",
            Some(json!({ "to": ["friend@example.com"], "text": "v2", "draft": first })),
        )
        .await
        .json()
        .pointer("/id")
        .and_then(Value::as_i64)
        .expect("id");
    assert_eq!(ids_in(&site, &signed, drafts).await, [second]);

    // Another user naming this draft leaves it alone.
    let other = site.sign_in("other@rsalehin24.me").await;
    let theirs = site
        .call(
            &other,
            "POST",
            "/api/webmail/drafts",
            Some(json!({ "text": "x", "draft": second })),
        )
        .await;
    assert_eq!(theirs.status, 200, "{}", theirs.body);
    assert_eq!(ids_in(&site, &signed, drafts).await, [second]);

    let sent = site
        .call(
            &signed,
            "POST",
            "/api/webmail/send",
            Some(json!({ "to": ["friend@example.com"], "text": "v2", "draft": second })),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.body);
    assert!(ids_in(&site, &signed, drafts).await.is_empty());
}

/// Regression (break-test 2026-12-05): a rename to the label's own name cleared its keyword
/// from every message.
#[tokio::test]
async fn renaming_a_label_to_its_own_name_keeps_it_on_messages() {
    let site = Site::new("webmail-rename-self");
    let (inbox, _) = site.mailbox("mail@rsalehin24.me");
    site.deliver(inbox, MESSAGE);
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let id = *ids_in(&site, &signed, inbox)
        .await
        .first()
        .expect("message");
    let label = site
        .call(
            &signed,
            "POST",
            "/api/webmail/labels",
            Some(json!({ "name": "Work" })),
        )
        .await
        .json()
        .pointer("/id")
        .and_then(Value::as_i64)
        .expect("label");
    let path = format!("/api/webmail/messages/{id}");
    site.call(
        &signed,
        "PUT",
        &format!("{path}/labels/{label}"),
        Some(json!({})),
    )
    .await;
    let renamed = site
        .call(
            &signed,
            "PATCH",
            &format!("/api/webmail/labels/{label}"),
            Some(json!({ "name": " Work " })),
        )
        .await;
    assert_eq!(renamed.status, 200, "{}", renamed.body);
    let message = site.call(&signed, "GET", &path, None).await.json();
    assert_eq!(message.pointer("/labels"), Some(&json!([label])));
    // Another account's label id lists nothing of theirs: it is not found.
    site.mailbox("other@rsalehin24.me");
    let other = site.sign_in("other@rsalehin24.me").await;
    site.call(
        &other,
        "GET",
        &format!("/api/webmail/messages?label={label}"),
        None,
    )
    .await
    .assert_error(404, "not_found");
}

/// Regression (break-test 2026-12-05): the dashboard's password reset left webmail sessions
/// alive.
#[tokio::test]
async fn a_dashboard_password_reset_ends_webmail_sessions() {
    let site = Site::new("webmail-reset-sessions");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let address = Address::parse("mail@rsalehin24.me").expect("address");
    site.store
        .lock()
        .expect("store")
        .reset_mailbox_password(
            &mailadmin_store::Operation {
                request_id: "7f1c0b9e-4a51-4d1e-9a39-6f0f5b0b8f00",
                address: &address,
                now: 2,
            },
            &Secret::new("new-hash".to_owned()),
        )
        .expect("reset");
    site.call(&signed, "GET", "/api/webmail/session", None)
        .await
        .assert_error(401, "authentication_required");
}

/// Regression (break-test 2026-12-05): a NUL in a search ended the FTS5 phrase early (500).
#[tokio::test]
async fn control_characters_in_a_search_split_words() {
    let site = Site::new("webmail-search-nul");
    let (inbox, _) = site.mailbox("mail@rsalehin24.me");
    site.deliver(inbox, MESSAGE);
    let signed = site.sign_in("mail@rsalehin24.me").await;
    for (query, found) in [
        ("%00", 0),
        ("a%00b", 0),
        ("invoice%00", 1),
        ("%22%28NEAR", 0),
    ] {
        let reply = site
            .call(
                &signed,
                "GET",
                &format!("/api/webmail/messages?q={query}"),
                None,
            )
            .await;
        assert_eq!(reply.status, 200, "{query}: {}", reply.body);
        assert_eq!(
            reply.json().pointer("/total"),
            Some(&json!(found)),
            "{query}"
        );
    }
}

/// Live updates: a signed-in stream opens as server-sent events and says `changed` after a
/// change; without a session there is no stream.
#[tokio::test]
async fn the_event_stream_reports_changes_to_a_signed_in_user() {
    use std::time::Duration;

    use tokio::io::AsyncWriteExt;

    let site = Site::new("webmail-events");
    let (inbox, _) = site.mailbox("mail@rsalehin24.me");
    site.deliver(inbox, MESSAGE);
    let signed = site.sign_in("mail@rsalehin24.me").await;
    site.send(&Request::new("GET", "/api/webmail/events", None))
        .await
        .assert_error(401, "authentication_required");

    let (mut client, server) = tokio::io::duplex(64 * 1024);
    let (_stop, stopping) = tokio::sync::watch::channel(false);
    let address = mailadmin_web::http::ClientAddress("192.0.2.7".parse().expect("ip"));
    tokio::spawn(mailadmin_web::http::serve_connection(
        server,
        (site.app.clone(), address),
        Duration::from_secs(5),
        stopping,
    ));
    let request = Request::new("GET", "/api/webmail/events", None).signed(&signed);
    client
        .write_all(request.raw().as_bytes())
        .await
        .expect("write");
    let opened = tokio::time::timeout(Duration::from_secs(5), read_until(&mut client, "retry:"))
        .await
        .expect("opened");
    assert!(
        opened.contains("content-type: text/event-stream"),
        "{opened}"
    );

    let id = *ids_in(&site, &signed, inbox)
        .await
        .first()
        .expect("message");
    let flagged = site
        .call(
            &signed,
            "PATCH",
            &format!("/api/webmail/messages/{id}"),
            Some(json!({ "seen": true })),
        )
        .await;
    assert_eq!(flagged.status, 200, "{}", flagged.body);
    let changed = tokio::time::timeout(
        Duration::from_secs(5),
        read_until(&mut client, "event: changed"),
    )
    .await
    .expect("changed");
    assert!(changed.contains("data: {}"), "{changed}");
}

/// Reads from `stream` until `needle` has arrived; returns all that was read.
async fn read_until(stream: &mut tokio::io::DuplexStream, needle: &str) -> String {
    use tokio::io::AsyncReadExt;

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

/// An upload request: raw bytes, name and type in the query.
fn upload_request(signed: &Signed, (query, content_type): (&str, &str), body: &str) -> String {
    format!(
        "POST /api/webmail/uploads?{query} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\
         Cookie: __Host-webmail={}\r\nX-CSRF-Token: {}\r\nOrigin: https://{HOST}\r\n\
         Content-Type: {content_type}\r\nContent-Length: {}\r\n\r\n{body}",
        signed.token,
        signed.csrf,
        body.len()
    )
}

async fn upload(site: &Site, signed: &Signed, name: &str, body: &str) -> i64 {
    let request = upload_request(
        signed,
        (
            &format!("name={name}&type=text/plain"),
            "application/octet-stream",
        ),
        body,
    );
    let reply = exchange_with(site.app.clone(), request.as_bytes()).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    reply
        .json()
        .pointer("/id")
        .and_then(Value::as_i64)
        .expect("id")
}

#[tokio::test]
async fn uploads_are_attached_once_and_only_by_their_owner() {
    let site = Site::new("webmail-uploads");
    site.mailbox("mail@rsalehin24.me");
    site.mailbox("other@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let other = site.sign_in("other@rsalehin24.me").await;

    let notes = upload(&site, &signed, "notes%20v1.txt", "first notes").await;
    // Another user can neither send nor see it.
    site.call(
        &other,
        "POST",
        "/api/webmail/send",
        Some(json!({ "to": ["a@example.org"], "attachments": [notes] })),
    )
    .await
    .assert_error(404, "not_found");

    let sent = site
        .call(
            &signed,
            "POST",
            "/api/webmail/send",
            Some(
                json!({ "to": ["a@example.org"], "text": "see attached", "attachments": [notes] }),
            ),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.body);
    let copy = sent
        .json()
        .pointer("/copy")
        .and_then(Value::as_i64)
        .expect("copy");
    let message = site
        .call(
            &signed,
            "GET",
            &format!("/api/webmail/messages/{copy}"),
            None,
        )
        .await
        .json();
    assert_eq!(
        message
            .pointer("/attachments/0/name")
            .and_then(Value::as_str),
        Some("notes v1.txt")
    );
    assert_eq!(
        message
            .pointer("/attachments/0/type")
            .and_then(Value::as_str),
        Some("text/plain")
    );
    // Used once: the upload is gone.
    site.call(
        &signed,
        "POST",
        "/api/webmail/send",
        Some(json!({ "to": ["a@example.org"], "attachments": [notes] })),
    )
    .await
    .assert_error(404, "not_found");

    let json_body = upload_request(&signed, ("name=x", "application/json"), "{}");
    exchange_with(site.app.clone(), json_body.as_bytes())
        .await
        .assert_error(415, "octet_stream_required");
    let bad_type = upload_request(
        &signed,
        ("name=x&type=text", "application/octet-stream"),
        "x",
    );
    exchange_with(site.app.clone(), bad_type.as_bytes())
        .await
        .assert_error(400, "invalid_upload_type");
    let too_big = format!(
        "POST /api/webmail/uploads HTTP/1.1\r\nHost: {HOST}\r\nOrigin: https://{HOST}\r\n\
         Content-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
        18 * 1024 * 1024 + 1
    );
    exchange_with(site.app.clone(), too_big.as_bytes())
        .await
        .assert_error(413, "body_limit_exceeded");
    // On the dashboard's name the route does not exist.
    let by_dashboard = upload_request(&signed, ("name=x", "application/octet-stream"), "x")
        .replace(&format!("Host: {HOST}"), &format!("Host: {ADMIN}"))
        .replace(
            &format!("Origin: https://{HOST}"),
            &format!("Origin: https://{ADMIN}"),
        );
    let refused = exchange_with(site.app.clone(), by_dashboard.as_bytes()).await;
    assert_eq!(
        refused.status, 415,
        "JSON stays required there: {}",
        refused.body
    );
}

#[tokio::test]
async fn a_draft_keeps_the_attachments_the_user_keeps() {
    let site = Site::new("webmail-draft-files");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let first = upload(&site, &signed, "a.txt", "aaa").await;
    let second = upload(&site, &signed, "b.txt", "bbb").await;
    let draft = site
        .call(
            &signed,
            "POST",
            "/api/webmail/drafts",
            Some(json!({ "text": "v1", "attachments": [first, second] })),
        )
        .await
        .json()
        .pointer("/id")
        .and_then(Value::as_i64)
        .expect("draft");
    let kept = site
        .call(
            &signed,
            "POST",
            "/api/webmail/drafts",
            Some(json!({ "text": "v2", "draft": draft, "draft_attachments": [1] })),
        )
        .await
        .json()
        .pointer("/id")
        .and_then(Value::as_i64)
        .expect("draft");
    let message = site
        .call(
            &signed,
            "GET",
            &format!("/api/webmail/messages/{kept}"),
            None,
        )
        .await
        .json();
    let names: Vec<&str> = message
        .pointer("/attachments")
        .and_then(Value::as_array)
        .expect("attachments")
        .iter()
        .filter_map(|attachment| attachment.pointer("/name").and_then(Value::as_str))
        .collect();
    assert_eq!(names, ["b.txt"]);
}

#[tokio::test]
async fn settings_are_saved_and_the_name_goes_into_from() {
    let site = Site::new("webmail-settings");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let saved = site
        .call(
            &signed,
            "PATCH",
            "/api/webmail/settings",
            Some(json!({ "display_name": " Reyan ", "signature": "-- \r\nReyan" })),
        )
        .await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let read = site
        .call(&signed, "GET", "/api/webmail/settings", None)
        .await
        .json();
    assert_eq!(
        read,
        json!({ "address": "mail@rsalehin24.me", "display_name": "Reyan", "signature": "-- \nReyan" })
    );
    for body in [
        json!({ "display_name": "a\u{7}b", "signature": "" }),
        json!({ "display_name": "", "signature": "x".repeat(3000) }),
    ] {
        site.call(&signed, "PATCH", "/api/webmail/settings", Some(body))
            .await
            .assert_error(400, "invalid_text");
    }
    let sent = site
        .call(
            &signed,
            "POST",
            "/api/webmail/send",
            Some(json!({ "to": ["a@example.org"], "text": "hi" })),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.body);
    let copy = sent
        .json()
        .pointer("/copy")
        .and_then(Value::as_i64)
        .expect("copy");
    let (kept, _) = site.raw(copy);
    assert!(
        kept.contains("From: \"Reyan\" <mail@rsalehin24.me>"),
        "{kept}"
    );
}

#[tokio::test]
async fn a_password_change_needs_the_current_one_and_ends_other_sessions() {
    let site = Site::new("webmail-password");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let other_browser = site.sign_in("mail@rsalehin24.me").await;
    site.call(
        &signed,
        "POST",
        "/api/webmail/password",
        Some(json!({ "current": "wrong", "new": "a fresh long password" })),
    )
    .await
    .assert_error(401, "authentication_failed");
    site.call(
        &signed,
        "POST",
        "/api/webmail/password",
        Some(json!({ "current": PASSWORD, "new": "short" })),
    )
    .await
    .assert_error(400, "invalid_mailbox_password");
    let changed = site
        .call(
            &signed,
            "POST",
            "/api/webmail/password",
            Some(json!({ "current": PASSWORD, "new": "a fresh long password" })),
        )
        .await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    let cookie = changed.header("set-cookie").expect("cookie").to_owned();
    let renewed = Signed {
        token: cookie
            .split(';')
            .next()
            .and_then(|pair| pair.strip_prefix("__Host-webmail="))
            .expect("token")
            .to_owned(),
        csrf: changed
            .json()
            .pointer("/csrf")
            .and_then(Value::as_str)
            .expect("csrf")
            .to_owned(),
    };
    for ended in [&signed, &other_browser] {
        site.call(ended, "GET", "/api/webmail/session", None)
            .await
            .assert_error(401, "authentication_required");
    }
    let session = site
        .call(&renewed, "GET", "/api/webmail/session", None)
        .await;
    assert_eq!(session.status, 200, "{}", session.body);
}

#[tokio::test]
async fn a_conversation_gathers_a_message_and_its_reply() {
    let site = Site::new("webmail-conversation");
    let (inbox, _) = site.mailbox("mail@rsalehin24.me");
    site.deliver(inbox, MESSAGE);
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let original = *ids_in(&site, &signed, inbox)
        .await
        .first()
        .expect("original");
    let reply = site
        .call(
            &signed,
            "POST",
            "/api/webmail/send",
            Some(json!({ "to": ["ann@example.net"], "text": "Thanks.", "in_reply_to": original })),
        )
        .await
        .json()
        .pointer("/copy")
        .and_then(Value::as_i64)
        .expect("copy");
    let thread = site
        .call(
            &signed,
            "GET",
            &format!("/api/webmail/messages/{reply}/conversation"),
            None,
        )
        .await;
    assert_eq!(thread.status, 200, "{}", thread.body);
    let ids: Vec<i64> = thread
        .json()
        .pointer("/items")
        .and_then(Value::as_array)
        .expect("items")
        .iter()
        .filter_map(|item| item.pointer("/id").and_then(Value::as_i64))
        .collect();
    assert_eq!(ids, [original, reply]);
    site.mailbox("other@rsalehin24.me");
    let other = site.sign_in("other@rsalehin24.me").await;
    site.call(
        &other,
        "GET",
        &format!("/api/webmail/messages/{reply}/conversation"),
        None,
    )
    .await
    .assert_error(404, "not_found");
}

/// Review 2026-12-05: an edited draft of a reply lost its thread when sent.
#[tokio::test]
async fn an_edited_reply_draft_keeps_its_thread() {
    let site = Site::new("webmail-draft-thread");
    let (inbox, _) = site.mailbox("mail@rsalehin24.me");
    site.deliver(inbox, MESSAGE);
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let original = *ids_in(&site, &signed, inbox)
        .await
        .first()
        .expect("original");
    let draft = site
        .call(
            &signed,
            "POST",
            "/api/webmail/drafts",
            Some(json!({ "to": ["ann@example.net"], "text": "draft", "in_reply_to": original })),
        )
        .await
        .json()
        .pointer("/id")
        .and_then(Value::as_i64)
        .expect("draft");
    let sent = site
        .call(
            &signed,
            "POST",
            "/api/webmail/send",
            Some(json!({ "to": ["ann@example.net"], "text": "final", "draft": draft })),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.body);
    let copy = sent
        .json()
        .pointer("/copy")
        .and_then(Value::as_i64)
        .expect("copy");
    let (kept, _) = site.raw(copy);
    assert!(
        kept.contains("In-Reply-To: <invoice@example.net>"),
        "{kept}"
    );
    assert!(kept.contains("References: <invoice@example.net>"), "{kept}");
}

/// Owner request 2026-12-05: an Unread view across folders.
#[tokio::test]
async fn the_unread_view_lists_unread_mail_from_every_folder_but_trash_and_junk() {
    let site = Site::new("webmail-unread");
    let (inbox, trash) = site.mailbox("mail@rsalehin24.me");
    site.deliver(inbox, MESSAGE);
    site.deliver(trash, MESSAGE);
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let unread = site
        .call(&signed, "GET", "/api/webmail/messages?unread=true", None)
        .await;
    assert_eq!(
        unread.json().pointer("/total"),
        Some(&json!(1)),
        "{}",
        unread.body
    );
    site.call(
        &signed,
        "GET",
        &format!("/api/webmail/messages?unread=true&folder={inbox}"),
        None,
    )
    .await
    .assert_error(422, "invalid_request");
}

/// Owner request 2026-12-05: a label takes a sender's mail, now and when it arrives later.
#[tokio::test]
async fn a_label_takes_mail_from_its_senders_now_and_later() {
    let site = Site::new("webmail-label-senders");
    let (inbox, _) = site.mailbox("mail@rsalehin24.me");
    site.deliver(inbox, MESSAGE);
    let signed = site.sign_in("mail@rsalehin24.me").await;
    let first = *ids_in(&site, &signed, inbox)
        .await
        .first()
        .expect("message");
    let label = site
        .call(
            &signed,
            "POST",
            "/api/webmail/labels",
            Some(json!({ "name": "Ann" })),
        )
        .await
        .json()
        .pointer("/id")
        .and_then(Value::as_i64)
        .expect("label");
    let senders = format!("/api/webmail/labels/{label}/senders");
    let added = site
        .call(
            &signed,
            "POST",
            &senders,
            Some(json!({ "address": " Ann@Example.net " })),
        )
        .await;
    assert_eq!(
        added.json().pointer("/labelled"),
        Some(&json!(1)),
        "{}",
        added.body
    );
    let mailbox = site
        .call(&signed, "GET", "/api/webmail/mailbox", None)
        .await
        .json();
    assert_eq!(
        mailbox.pointer("/labels/0/senders"),
        Some(&json!(["ann@example.net"]))
    );

    site.deliver(
        inbox,
        &MESSAGE.replace("Quarterly invoice", "Second invoice"),
    );
    let ids = ids_in(&site, &signed, inbox).await;
    let later = *ids.iter().find(|id| **id != first).expect("later");
    let read = site
        .call(
            &signed,
            "GET",
            &format!("/api/webmail/messages/{later}"),
            None,
        )
        .await
        .json();
    assert_eq!(
        read.pointer("/labels"),
        Some(&json!([label])),
        "new mail from the sender is labelled"
    );

    site.call(
        &signed,
        "POST",
        &senders,
        Some(json!({ "address": "not an address" })),
    )
    .await
    .assert_error(400, "invalid_recipient");
    site.mailbox("other@rsalehin24.me");
    let other = site.sign_in("other@rsalehin24.me").await;
    site.call(
        &other,
        "POST",
        &senders,
        Some(json!({ "address": "x@example.org" })),
    )
    .await
    .assert_error(404, "not_found");
    let removed = site
        .call(
            &signed,
            "DELETE",
            &senders,
            Some(json!({ "address": "ann@example.net" })),
        )
        .await;
    assert_eq!(removed.status, 200, "{}", removed.body);
    let mailbox = site
        .call(&signed, "GET", "/api/webmail/mailbox", None)
        .await
        .json();
    assert_eq!(mailbox.pointer("/labels/0/senders"), Some(&json!([])));
}

/// The current code of the authenticator whose base32 secret is `secret`, `ahead` steps on.
fn totp(secret: &str, ahead: i64) -> String {
    let now = support::client::now();
    mailadmin_web::TotpSecret::from_bytes(support::base32(secret))
        .code(now / 30 + ahead)
        .expect("code")
}

async fn login_reply(site: &Site, password: &str) -> Reply {
    site.send(&Request::new(
        "POST",
        "/api/webmail/login",
        Some(json!({ "email": "mail@rsalehin24.me", "password": password })),
    ))
    .await
}

/// D-261: two-step sign-in for mailbox users, recovery codes, app passwords, connection
/// details, and the owner's reset.
#[tokio::test]
async fn two_step_sign_in_codes_app_passwords_and_the_owners_reset() {
    let site = Site::new("webmail-two-step");
    site.mailbox("mail@rsalehin24.me");
    let signed = site.sign_in("mail@rsalehin24.me").await;
    site.call(
        &signed,
        "POST",
        "/api/webmail/two-step/begin",
        Some(json!({ "password": "wrong" })),
    )
    .await
    .assert_error(401, "authentication_failed");
    let offer = site
        .call(
            &signed,
            "POST",
            "/api/webmail/two-step/begin",
            Some(json!({ "password": PASSWORD })),
        )
        .await
        .json();
    let secret = offer
        .pointer("/secret")
        .and_then(Value::as_str)
        .expect("secret")
        .to_owned();
    assert!(
        offer
            .pointer("/qr")
            .and_then(Value::as_str)
            .expect("qr")
            .starts_with("data:image/svg+xml;base64,")
    );
    assert!(
        offer
            .pointer("/uri")
            .and_then(Value::as_str)
            .expect("uri")
            .contains("otpauth://totp/mail.example.org:mail%40rsalehin24.me")
    );
    site.call(
        &signed,
        "POST",
        "/api/webmail/two-step/enable",
        Some(json!({ "code": "000000" })),
    )
    .await
    .assert_error(401, "authentication_failed");
    let enabled = site
        .call(
            &signed,
            "POST",
            "/api/webmail/two-step/enable",
            Some(json!({ "code": totp(&secret, 0) })),
        )
        .await
        .json();
    let codes: Vec<String> = enabled
        .pointer("/recovery_codes")
        .and_then(Value::as_array)
        .expect("codes")
        .iter()
        .filter_map(|code| code.as_str().map(str::to_owned))
        .collect();
    assert_eq!(codes.len(), 8);

    // Sign-in now takes a second step; a code works once.
    let first = login_reply(&site, PASSWORD).await.json();
    assert_eq!(first.pointer("/two_step"), Some(&json!(true)));
    let challenge = first
        .pointer("/challenge")
        .and_then(Value::as_str)
        .expect("challenge")
        .to_owned();
    let code_request = |challenge: &str, code: &str| {
        Request::new(
            "POST",
            "/api/webmail/login/code",
            Some(json!({ "challenge": challenge, "code": code })),
        )
    };
    site.send(&code_request(&challenge, "123456"))
        .await
        .assert_error(401, "authentication_failed");
    let code = totp(&secret, 1);
    let passed = site.send(&code_request(&challenge, &code)).await;
    assert_eq!(passed.status, 200, "{}", passed.body);
    assert!(
        passed
            .header("set-cookie")
            .expect("cookie")
            .starts_with("__Host-webmail=")
    );
    let again = login_reply(&site, PASSWORD).await.json();
    let challenge = again
        .pointer("/challenge")
        .and_then(Value::as_str)
        .expect("challenge")
        .to_owned();
    site.send(&code_request(&challenge, &code))
        .await
        .assert_error(401, "authentication_failed");
    let recovered = site
        .send(&code_request(&challenge, codes.first().expect("code")))
        .await;
    assert_eq!(recovered.status, 200, "a recovery code: {}", recovered.body);

    // App passwords for mail apps, and what they connect with.
    let app = site
        .call(
            &signed,
            "POST",
            "/api/webmail/app-passwords",
            Some(json!({ "name": "Phone" })),
        )
        .await
        .json();
    let app_password = app
        .pointer("/password")
        .and_then(Value::as_str)
        .expect("password");
    assert_eq!(app_password.len(), 23);
    let security = site
        .call(&signed, "GET", "/api/webmail/security", None)
        .await
        .json();
    assert_eq!(security.pointer("/two_step"), Some(&json!(true)));
    assert_eq!(security.pointer("/recovery_codes_left"), Some(&json!(7)));
    assert_eq!(
        security.pointer("/app_passwords/0/name"),
        Some(&json!("Phone"))
    );
    let connection = site
        .call(&signed, "GET", "/api/webmail/connection", None)
        .await
        .json();
    assert_eq!(
        (
            connection.pointer("/incoming/port"),
            connection.pointer("/outgoing/port"),
            connection.pointer("/app_passwords")
        ),
        (Some(&json!(993)), Some(&json!(587)), Some(&json!(true)))
    );

    // The owner's reset (for a lost authenticator): one step again.
    let address = Address::parse("mail@rsalehin24.me").expect("address");
    let was_on = site.mailboxes.reset_two_step(&address).expect("reset");
    assert!(was_on);
    let plain = login_reply(&site, PASSWORD).await;
    assert_eq!(
        plain.json().pointer("/authenticated"),
        Some(&json!(true)),
        "{}",
        plain.body
    );
}

/// D-264: the owner requires two-step sign-in; the next sign-in sets it up before any mail, it
/// cannot be turned off, and after the owner's reset the setup comes again.
#[tokio::test]
async fn a_required_two_step_is_set_up_at_sign_in_and_cannot_be_turned_off() {
    let site = Site::new("webmail-two-step-required");
    site.mailbox("mail@rsalehin24.me");
    let address = Address::parse("mail@rsalehin24.me").expect("address");
    site.mailboxes
        .require_two_step(&address, true)
        .expect("require");
    let first = login_reply(&site, PASSWORD).await;
    assert!(
        first.header("set-cookie").is_none(),
        "no session before the setup"
    );
    let challenge = first
        .json()
        .pointer("/challenge")
        .and_then(Value::as_str)
        .expect("challenge")
        .to_owned();
    assert_eq!(first.json().pointer("/two_step_setup"), Some(&json!(true)));
    let offer = site
        .send(&Request::new(
            "POST",
            "/api/webmail/login/setup",
            Some(json!({ "challenge": challenge })),
        ))
        .await
        .json();
    let secret = offer
        .pointer("/secret")
        .and_then(Value::as_str)
        .expect("secret")
        .to_owned();
    let enable = |code: String| {
        Request::new(
            "POST",
            "/api/webmail/login/setup/enable",
            Some(json!({ "challenge": challenge, "code": code })),
        )
    };
    site.send(&enable("000000".to_owned()))
        .await
        .assert_error(401, "authentication_failed");
    let done = site.send(&enable(totp(&secret, 0))).await;
    assert_eq!(done.status, 200, "{}", done.body);
    assert_eq!(
        done.json()
            .pointer("/recovery_codes")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(8)
    );
    let cookie = done.header("set-cookie").expect("cookie").to_owned();
    let signed = Signed {
        token: cookie
            .split(';')
            .next()
            .and_then(|pair| pair.strip_prefix("__Host-webmail="))
            .expect("token")
            .to_owned(),
        csrf: done
            .json()
            .pointer("/csrf")
            .and_then(Value::as_str)
            .expect("csrf")
            .to_owned(),
    };
    let security = site
        .call(&signed, "GET", "/api/webmail/security", None)
        .await
        .json();
    assert_eq!(
        (security.pointer("/two_step"), security.pointer("/required")),
        (Some(&json!(true)), Some(&json!(true)))
    );
    site.call(
        &signed,
        "POST",
        "/api/webmail/two-step/disable",
        Some(json!({ "password": PASSWORD })),
    )
    .await
    .assert_error(409, "two_step_required");
    // A setup challenge is not a code challenge, nor the other way round.
    site.send(&Request::new(
        "POST",
        "/api/webmail/login/code",
        Some(json!({ "challenge": challenge, "code": "123456" })),
    ))
    .await
    .assert_error(401, "authentication_required");

    assert!(site.mailboxes.reset_two_step(&address).expect("reset"));
    let again = login_reply(&site, PASSWORD).await.json();
    assert_eq!(
        again.pointer("/two_step_setup"),
        Some(&json!(true)),
        "the reset leads to the setup again"
    );
}
