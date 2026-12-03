//! A browser's view of the dashboard: requests with the cookie and CSRF token.

use mailadmin_web::TotpSecret;
use mailadmin_web::http::{Assets, Boundary, BoundaryLimits, router};
use serde_json::{Value, json};

use std::sync::{Arc, Mutex};

use mailadmin_store::Store;
use mailadmin_web::SecretKeys;
use rustls::ClientConfig;

use super::{HOST, ORIGIN, OWNER, Reply, awaiting_setup_with, base32, exchange_with, get};

pub const PASSWORD: &str = "a long dashboard password";

pub struct Client {
    _directory: tempfile::TempDir,
    pub app: axum::Router,
    pub store: Arc<Mutex<Store>>,
    pub keys: Arc<SecretKeys>,
    pub dns: Arc<super::FakeDns>,
    pub domains: mailadmin_web::domains::DomainsDesk,
    pub monitor: mailadmin_web::monitor::Monitor,
}

impl Client {
    pub fn new() -> (Self, String) {
        let roots = mailadmin_net::trusted_roots().expect("roots");
        Self::trusting(roots)
    }

    /// A dashboard whose relay client trusts `roots` (a test relay's certificate).
    pub fn trusting(roots: Arc<ClientConfig>) -> (Self, String) {
        let directory = tempfile::tempdir().expect("directory");
        let (parts, token) = awaiting_setup_with(directory.path(), (Assets::new([]), roots));
        let domains = parts.dashboard.domains.clone();
        let monitor = parts.dashboard.monitor.clone();
        let app = router(
            Boundary::new(HOST, BoundaryLimits::default()),
            parts.dashboard,
        );
        let client = Self {
            _directory: directory,
            app,
            store: parts.store,
            keys: parts.keys,
            dns: parts.dns,
            domains,
            monitor,
        };
        (client, token.expose().clone())
    }

    pub async fn send(&self, method: &str, path: &str, headers: &str, body: &Value) -> Reply {
        let body = body.to_string();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nOrigin: {ORIGIN}\r\n\
             Content-Type: application/json\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        exchange_with(self.app.clone(), request.as_bytes()).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Reply {
        self.send("POST", path, "", &body).await
    }

    /// A state change inside a session: cookie and CSRF token.
    pub async fn post_in(&self, session: &Session, path: &str, body: Value) -> Reply {
        self.send_in(session, ("POST", path), body).await
    }

    /// A request with the session cookie and CSRF token.
    pub async fn send_in(
        &self,
        session: &Session,
        (method, path): (&str, &str),
        body: Value,
    ) -> Reply {
        let headers = format!(
            "Cookie: {}\r\nX-CSRF-Token: {}\r\n",
            session.cookie, session.csrf
        );
        self.send(method, path, &headers, &body).await
    }

    pub async fn get_in(&self, session: &Session, path: &str) -> Reply {
        let request = get(path).replace(
            "\r\n\r\n",
            &format!("\r\nCookie: {}\r\n\r\n", session.cookie),
        );
        exchange_with(self.app.clone(), request.as_bytes()).await
    }

    /// Setup to the end; returns the recovery codes.
    pub async fn set_up(&self, token: &str) -> Vec<String> {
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
    pub async fn sign_in(&self, recovery: &str) -> Session {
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

pub struct Session {
    pub cookie: String,
    pub csrf: String,
    pub set_cookie: String,
}

pub fn now() -> i64 {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock");
    i64::try_from(elapsed.as_secs()).expect("time")
}

pub fn text(body: &Value, key: &str) -> String {
    body.get(key)
        .and_then(Value::as_str)
        .expect("text field")
        .to_owned()
}

pub fn strings(body: &Value, key: &str) -> Vec<String> {
    let list = body.get(key).and_then(Value::as_array).expect("list");
    list.iter()
        .map(|value| value.as_str().expect("string").to_owned())
        .collect()
}
