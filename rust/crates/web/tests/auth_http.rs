//! The sign-in routes over HTTP, as the UI calls them (01-FRONTEND section 2.2): setup,
//! password and second factor, the session cookie, CSRF and the grants.

#![allow(clippy::expect_used)]

mod support;

use mailadmin_web::TotpSecret;
use mailadmin_web::http::{Assets, Boundary, BoundaryLimits, router};
use serde_json::{Value, json};
use support::{HOST, ORIGIN, OWNER, Reply, awaiting_setup, base32, exchange_with, get};

const PASSWORD: &str = "a long dashboard password";

struct Client {
    _directory: tempfile::TempDir,
    app: axum::Router,
}

impl Client {
    fn new() -> (Self, String) {
        let directory = tempfile::tempdir().expect("directory");
        let (dashboard, token) = awaiting_setup(directory.path(), Assets::new([]));
        let app = router(Boundary::new(HOST, BoundaryLimits::default()), dashboard);
        let client = Self {
            _directory: directory,
            app,
        };
        (client, token.expose().clone())
    }

    async fn send(&self, method: &str, path: &str, headers: &str, body: &Value) -> Reply {
        let body = body.to_string();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nOrigin: {ORIGIN}\r\n\
             Content-Type: application/json\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        exchange_with(self.app.clone(), request.as_bytes()).await
    }

    async fn post(&self, path: &str, body: Value) -> Reply {
        self.send("POST", path, "", &body).await
    }

    /// A state change inside a session: cookie and CSRF token.
    async fn post_in(&self, session: &Session, path: &str, body: Value) -> Reply {
        let headers = format!(
            "Cookie: {}\r\nX-CSRF-Token: {}\r\n",
            session.cookie, session.csrf
        );
        self.send("POST", path, &headers, &body).await
    }

    async fn get_in(&self, session: &Session, path: &str) -> Reply {
        let request = get(path).replace(
            "\r\n\r\n",
            &format!("\r\nCookie: {}\r\n\r\n", session.cookie),
        );
        exchange_with(self.app.clone(), request.as_bytes()).await
    }

    /// Setup to the end; returns the recovery codes.
    async fn set_up(&self, token: &str) -> Vec<String> {
        let offer = self.post("/api/setup", json!({ "token": token })).await;
        assert_eq!(offer.status, 200, "{}", offer.body);
        let secret = text(&offer.json(), "secret");
        assert!(text(&offer.json(), "qr").starts_with("data:image/svg+xml;base64,"));
        let totp = TotpSecret::from_bytes(base32(&secret));
        let code = totp.code(now() / 30).expect("code");
        let body = json!({ "token": token, "password": PASSWORD, "code": code });
        let done = self.post("/api/setup", body).await;
        assert_eq!(done.status, 200, "{}", done.body);
        assert_eq!(done.json().get("initialized"), Some(&json!(true)));
        strings(&done.json(), "recovery_codes")
    }

    /// Password, then a recovery code (a TOTP step would need a new 30 s window).
    async fn sign_in(&self, recovery: &str) -> Session {
        let login = self
            .post(
                "/api/login",
                json!({ "email": OWNER, "password": PASSWORD }),
            )
            .await;
        assert_eq!(login.status, 200, "{}", login.body);
        assert_eq!(login.json().get("email_otp_available"), Some(&json!(false)));
        let challenge = text(&login.json(), "challenge");
        let body = json!({ "challenge": challenge, "factor": "recovery", "code": recovery });
        let verified = self.post("/api/2fa/verify", body).await;
        assert_eq!(verified.status, 200, "{}", verified.body);
        let cookie = verified.header("set-cookie").expect("cookie").to_owned();
        let pair = cookie.split(';').next().expect("pair").to_owned();
        Session {
            cookie: pair,
            csrf: text(&verified.json(), "csrf"),
            set_cookie: cookie,
        }
    }
}

struct Session {
    cookie: String,
    csrf: String,
    set_cookie: String,
}

fn now() -> i64 {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock");
    i64::try_from(elapsed.as_secs()).expect("time")
}

fn text(body: &Value, key: &str) -> String {
    body.get(key)
        .and_then(Value::as_str)
        .expect("text field")
        .to_owned()
}

fn strings(body: &Value, key: &str) -> Vec<String> {
    let list = body.get(key).and_then(Value::as_array).expect("list");
    list.iter()
        .map(|value| value.as_str().expect("string").to_owned())
        .collect()
}

#[tokio::test]
async fn setup_login_and_the_session_cookie() {
    let (client, token) = Client::new();
    let codes = client.set_up(&token).await;
    assert_eq!(codes.len(), 5);
    client
        .post("/api/setup", json!({ "token": token }))
        .await
        .assert_error(403, "setup_denied");

    let session = client.sign_in(codes.first().expect("code")).await;
    for attribute in [
        "Max-Age=43200",
        "Path=/",
        "Secure",
        "HttpOnly",
        "SameSite=Strict",
    ] {
        assert!(
            session.set_cookie.contains(attribute),
            "{}",
            session.set_cookie
        );
    }
    assert!(session.cookie.starts_with("__Host-mail_admin="));
    let current = client.get_in(&session, "/api/session").await;
    assert_eq!(current.status, 200);
    assert_eq!(text(&current.json(), "csrf"), session.csrf);
    assert_eq!(current.header("cache-control"), Some("no-store"));
    let anonymous = exchange_with(client.app.clone(), get("/api/session").as_bytes()).await;
    anonymous.assert_error(401, "authentication_required");
}

#[tokio::test]
async fn closed_schemas_refuse_unknown_fields_wrong_types_and_half_setups() {
    let (client, token) = Client::new();
    let extra = json!({ "email": OWNER, "password": PASSWORD, "remember": true });
    client
        .post("/api/login", extra)
        .await
        .assert_error(422, "invalid_request");
    let typed = json!({ "email": OWNER, "password": 12 });
    client
        .post("/api/login", typed)
        .await
        .assert_error(422, "invalid_request");
    let half = json!({ "token": token, "password": PASSWORD });
    client
        .post("/api/setup", half)
        .await
        .assert_error(400, "invalid_setup_request");
    let factor = json!({ "challenge": "x", "factor": "sms", "code": "1" });
    client
        .post("/api/2fa/verify", factor)
        .await
        .assert_error(422, "invalid_request");
    let long = json!({ "email": OWNER, "password": "x".repeat(1025) });
    client
        .post("/api/login", long)
        .await
        .assert_error(422, "invalid_request");
}

#[tokio::test]
async fn wrong_password_and_wrong_factor_are_the_same_failure() {
    let (client, token) = Client::new();
    client.set_up(&token).await;
    let wrong = json!({ "email": OWNER, "password": "another long password!" });
    client
        .post("/api/login", wrong)
        .await
        .assert_error(401, "authentication_failed");
    let login = client
        .post(
            "/api/login",
            json!({ "email": OWNER, "password": PASSWORD }),
        )
        .await;
    let challenge = text(&login.json(), "challenge");
    let body = json!({ "challenge": challenge, "factor": "recovery", "code": "nope" });
    client
        .post("/api/2fa/verify", body)
        .await
        .assert_error(401, "authentication_failed");
    let email = json!({ "challenge": challenge, "factor": "email", "code": "123456" });
    client
        .post("/api/2fa/verify", email)
        .await
        .assert_error(403, "email_otp_unavailable");
    let send = json!({ "challenge": challenge, "purpose": "login" });
    client
        .post("/api/2fa/send-otp", send)
        .await
        .assert_error(403, "email_otp_unavailable");
}

#[tokio::test]
async fn state_changes_in_a_session_need_its_csrf_token() {
    let (client, token) = Client::new();
    let codes = client.set_up(&token).await;
    let session = client.sign_in(codes.first().expect("code")).await;
    let other = client.sign_in(codes.get(1).expect("code")).await;
    let cookie_only = format!("Cookie: {}\r\n", session.cookie);
    let reply = client
        .send("POST", "/api/logout", &cookie_only, &json!({}))
        .await;
    reply.assert_error(403, "invalid_csrf_token");
    let foreign = Session {
        cookie: session.cookie.clone(),
        csrf: other.csrf.clone(),
        set_cookie: String::new(),
    };
    client
        .post_in(&foreign, "/api/logout", json!({}))
        .await
        .assert_error(403, "invalid_csrf_token");

    let out = client.post_in(&session, "/api/logout", json!({})).await;
    assert_eq!(out.status, 200);
    assert_eq!(out.json().get("revoked"), Some(&json!(true)));
    assert!(
        out.header("set-cookie")
            .expect("cleared")
            .contains("Max-Age=0")
    );
    client
        .get_in(&session, "/api/session")
        .await
        .assert_error(401, "authentication_required");
    assert_eq!(client.get_in(&other, "/api/session").await.status, 200);
}

#[tokio::test]
async fn settings_need_reauth_and_operations_a_confirmation() {
    let (client, token) = Client::new();
    let codes = client.set_up(&token).await;
    let session = client.sign_in(codes.first().expect("code")).await;
    let password = json!({ "password": "a brand new dashboard password" });
    let reply = client
        .post_in(&session, "/api/security/password", password.clone())
        .await;
    reply.assert_error(403, "recent_authentication_required");

    let owner = json!({ "email": OWNER, "password": PASSWORD });
    let confirmed = client
        .post_in(&session, "/api/security/confirm", owner.clone())
        .await;
    assert_eq!(confirmed.json().get("grant_seconds"), Some(&json!(300)));
    let reply = client
        .post_in(&session, "/api/security/password", password.clone())
        .await;
    reply.assert_error(403, "recent_authentication_required");

    let reauth = client
        .post_in(&session, "/api/security/reauth", owner)
        .await;
    let challenge = text(&reauth.json(), "challenge");
    let factor = json!({ "challenge": challenge, "factor": "recovery", "code": codes.get(1) });
    let verified = client
        .post_in(&session, "/api/security/reauth/verify", factor)
        .await;
    assert_eq!(
        verified.json().get("grant_seconds"),
        Some(&json!(300)),
        "{}",
        verified.body
    );

    let email = client
        .get_in(&session, "/api/security/email-authentication")
        .await;
    assert_eq!(email.json().get("recipient"), Some(&json!(OWNER)));
    assert_eq!(email.json().get("available"), Some(&json!(false)));
    let enable = client
        .send(
            "PUT",
            "/api/security/email-authentication",
            &format!(
                "Cookie: {}\r\nX-CSRF-Token: {}\r\n",
                session.cookie, session.csrf
            ),
            &json!({ "enabled": true }),
        )
        .await;
    enable.assert_error(409, "email_delivery_confirmation_required");

    let renewed = client
        .post_in(&session, "/api/security/recovery-codes", json!({}))
        .await;
    assert_eq!(renewed.status, 200, "{}", renewed.body);
    assert_eq!(strings(&renewed.json(), "recovery_codes").len(), 5);
    assert!(
        renewed
            .header("set-cookie")
            .expect("cleared")
            .contains("Max-Age=0")
    );
    client
        .get_in(&session, "/api/session")
        .await
        .assert_error(401, "authentication_required");
}

#[tokio::test]
async fn too_many_attempts_are_rate_limited_with_retry_after() {
    let (client, token) = Client::new();
    client.set_up(&token).await;
    let wrong = json!({ "email": OWNER, "password": "another long password!" });
    // Setup used two attempts of this client's 15.
    for _ in 0..13 {
        client
            .post("/api/login", wrong.clone())
            .await
            .assert_error(401, "authentication_failed");
    }
    let limited = client.post("/api/login", wrong).await;
    limited.assert_error(429, "rate_limited");
    let wait: i64 = limited
        .header("retry-after")
        .expect("retry")
        .parse()
        .expect("seconds");
    assert!((1..=900).contains(&wait), "{wait}");
}
