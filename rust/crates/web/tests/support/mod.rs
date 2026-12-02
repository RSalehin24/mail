//! Raw HTTP/1.1 over in-memory connections, and a dashboard over a fresh store.

#![allow(dead_code)]

pub mod client;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailadmin_auth::PasswordHasher;
use mailadmin_core::Secret;
use mailadmin_store::Store;
use mailadmin_web::http::{Assets, ClientAddress, Dashboard, serve_connection};
use mailadmin_web::mailboxes::Mailboxes;
use mailadmin_web::sign_in::Authenticator;
use mailadmin_web::{SecretKeys, issue_setup_token};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

pub const OWNER: &str = "owner@example.org";

/// A dashboard over a new store in `directory`, with its sealing keys.
pub fn dashboard(directory: &Path, assets: Arc<Assets>) -> Dashboard {
    let store = Store::open(directory).expect("store");
    let keys = SecretKeys::load_or_create(directory).expect("keys");
    over(store, keys, assets)
}

/// A dashboard waiting for first-run setup, and its setup token.
pub fn awaiting_setup(directory: &Path, assets: Arc<Assets>) -> (Dashboard, Secret<String>) {
    let mut store = Store::open(directory).expect("store");
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs(),
    )
    .expect("time");
    let token = issue_setup_token(&mut store, directory, now).expect("token");
    let keys = SecretKeys::load(directory).expect("keys");
    (over(store, keys, assets), token)
}

/// Unpadded base32 to bytes, for the secret a setup offer shows.
pub fn base32(text: &str) -> Vec<u8> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let (mut bytes, mut buffer, mut bits) = (Vec::new(), 0_u32, 0_u32);
    for character in text.bytes() {
        let value = ALPHABET
            .iter()
            .position(|&c| c == character)
            .expect("digit");
        buffer = (buffer << 5) | u32::try_from(value).expect("small");
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            bytes.push(u8::try_from((buffer >> bits) & 0xff).expect("byte"));
        }
    }
    bytes
}

/// The primary domain the tests create mailboxes in, as `serve` adds it at start.
pub const DOMAIN: &str = "rsalehin24.me";

fn over(mut store: Store, keys: SecretKeys, assets: Arc<Assets>) -> Dashboard {
    store.ensure_primary_domain(DOMAIN, 1).expect("domain");
    let store = Arc::new(Mutex::new(store));
    let hasher = Arc::new(PasswordHasher::new());
    let auth = Authenticator::new(
        Arc::clone(&store),
        Arc::new(keys),
        Arc::clone(&hasher),
        OWNER,
    );
    Dashboard {
        assets,
        auth,
        mailboxes: Mailboxes::new(store, hasher),
        hostname: HOST.to_owned(),
    }
}

pub const HOST: &str = "mail.example.org";
pub const ORIGIN: &str = "https://mail.example.org";

pub struct Reply {
    pub status: u16,
    pub head: String,
    pub body: String,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).expect("json body")
    }

    /// A refusal: JSON with the code, and the same id as `X-Request-Id`.
    pub fn assert_error(&self, status: u16, code: &str) {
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

pub fn parse(raw: &[u8]) -> Reply {
    let text = String::from_utf8_lossy(raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("head");
    let status = head.get(9..12).expect("status").parse().expect("number");
    Reply {
        status,
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

/// Sends `request` over one in-memory connection and reads the reply until it closes.
pub async fn exchange_with(app: axum::Router, request: &[u8]) -> Reply {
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

pub fn get(path: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n")
}

pub fn post(path: &str, extra: &str, body: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n{extra}\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

pub fn json_post(path: &str, body: &str) -> String {
    let extra = format!("Origin: {ORIGIN}\r\nContent-Type: application/json\r\n");
    post(path, &extra, body)
}
