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
        .assert_error(503, "webmail_unavailable");
    // The dashboard keeps its own framing and policy.
    let mut health = Request::new("GET", "/api/health", None);
    health.host = ADMIN;
    let health = site.send(&health).await;
    assert_eq!(health.header("x-frame-options"), Some("DENY"));
}
