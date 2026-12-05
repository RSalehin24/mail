//! Raw HTTP/1.1 over in-memory connections, and a dashboard over a fresh store.

#![allow(dead_code)]

pub mod client;
pub mod fake_apis;
#[path = "../../../net/tests/relay_support/mod.rs"]
pub mod relay_support;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailadmin_auth::PasswordHasher;
use mailadmin_core::{Address, Secret};
use mailadmin_net::{Answer, DomainDns, HttpsClient, Lookup};
use mailadmin_net::{
    Changes, RateLimits, SignIn, Storage, Submission, SubmissionSettings, TlsSource,
};
use mailadmin_store::{RelayChange, Store};
use mailadmin_web::backups::BackupsDesk;
use mailadmin_web::dns_setup::{DnsSetup, SetupParts};
use mailadmin_web::domains::DomainsDesk;
use mailadmin_web::forwarding::ForwardingDesk;
use mailadmin_web::http::{Assets, ClientAddress, Dashboard, serve_connection};
use mailadmin_web::mailboxes::Mailboxes;
use mailadmin_web::monitor::{Monitor, MonitorParts};
use mailadmin_web::recovery::RecoveryDesk;
use mailadmin_web::relay::SavedRelaySource;
use mailadmin_web::relay_desk::{DeskParts, QUOTA_LIMITS, RelayDesk};
use mailadmin_web::sign_in::Authenticator;
use mailadmin_web::webmail::{Webmail, WebmailParts};
use mailadmin_web::{SecretKeys, issue_setup_token};
use rustls::ClientConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

pub const OWNER: &str = "owner@example.org";

/// A fixed DNS table for the domain checks; unknown names are `Missing`.
#[derive(Debug, Default)]
pub struct FakeDns {
    pub mx: Mutex<HashMap<String, Lookup<Vec<String>>>>,
    pub txt: Mutex<HashMap<String, Lookup<Vec<String>>>>,
    pub cname: Mutex<HashMap<String, Lookup<Vec<String>>>>,
}

impl FakeDns {
    fn answer<'a>(table: &Mutex<HashMap<String, Lookup<Vec<String>>>>, name: &str) -> Answer<'a> {
        let found = table
            .lock()
            .expect("table")
            .get(name)
            .cloned()
            .unwrap_or(Lookup::Missing);
        Box::pin(async move { found })
    }

    /// Everything a working subdomain has.
    pub fn complete(&self, domain: &str) {
        self.mx
            .lock()
            .expect("mx")
            .insert(domain.to_owned(), Lookup::Found(vec![HOST.to_owned()]));
        self.txt.lock().expect("txt").insert(
            domain.to_owned(),
            Lookup::Found(vec!["v=spf1 include:spf.brevo.com ~all".to_owned()]),
        );
        self.cname.lock().expect("cname").insert(
            format!("brevo1._domainkey.{domain}"),
            Lookup::Found(vec!["b1.example.dkim.brevo.com".to_owned()]),
        );
    }
}

impl DomainDns for FakeDns {
    fn mx<'a>(&'a self, name: &'a str) -> Answer<'a> {
        Self::answer(&self.mx, name)
    }

    fn txt<'a>(&'a self, name: &'a str) -> Answer<'a> {
        Self::answer(&self.txt, name)
    }

    fn cname<'a>(&'a self, name: &'a str) -> Answer<'a> {
        Self::answer(&self.cname, name)
    }
}

/// Sets one field of a JSON object.
pub fn set(body: &mut serde_json::Value, key: &str, value: serde_json::Value) {
    body.as_object_mut()
        .expect("an object")
        .insert(key.to_owned(), value);
}

/// A dashboard with the store and keys behind it, for tests that reach past the routes.
pub struct Parts {
    pub dashboard: Dashboard,
    pub store: Arc<Mutex<Store>>,
    pub keys: Arc<SecretKeys>,
    pub dns: Arc<FakeDns>,
    /// The server's stop signal as the webmail hears it (`serve` shares it with the listener).
    pub stop: watch::Sender<bool>,
}

/// A dashboard over a new store in `directory`, with its sealing keys.
pub fn dashboard(directory: &Path, assets: Arc<Assets>) -> Dashboard {
    let store = Store::open(directory).expect("store");
    let keys = SecretKeys::load_or_create(directory).expect("keys");
    over((store, directory), keys, (assets, real_roots(), OWNER)).dashboard
}

/// The same, with the store and keys behind it.
pub fn parts(directory: &Path, assets: Arc<Assets>) -> Parts {
    let store = Store::open(directory).expect("store");
    let keys = SecretKeys::load_or_create(directory).expect("keys");
    over((store, directory), keys, (assets, real_roots(), OWNER))
}

fn real_roots() -> Arc<ClientConfig> {
    mailadmin_net::trusted_roots().expect("roots")
}

/// A dashboard waiting for first-run setup, and its setup token.
pub fn awaiting_setup(directory: &Path, assets: Arc<Assets>) -> (Dashboard, Secret<String>) {
    let (parts, token) = awaiting_setup_with(directory, (assets, real_roots()));
    (parts.dashboard, token)
}

/// The same, with the roots the relay client trusts.
pub fn awaiting_setup_with(
    directory: &Path,
    (assets, roots): (Arc<Assets>, Arc<ClientConfig>),
) -> (Parts, Secret<String>) {
    awaiting_setup_for(directory, (assets, roots, OWNER))
}

/// The same, for an owner who signs in with `owner` (the UI fixture uses the UI's address).
pub fn awaiting_setup_for(
    directory: &Path,
    (assets, roots, owner): (Arc<Assets>, Arc<ClientConfig>, &str),
) -> (Parts, Secret<String>) {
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
    (
        over((store, directory), keys, (assets, roots, owner)),
        token,
    )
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

fn over(
    (mut store, directory): (Store, &Path),
    keys: SecretKeys,
    (assets, roots, owner): (Arc<Assets>, Arc<ClientConfig>, &str),
) -> Parts {
    store.ensure_primary_domain(DOMAIN, 1).expect("domain");
    let store = Arc::new(Mutex::new(store));
    let keys = Arc::new(keys);
    let dns = Arc::new(FakeDns::default());
    let hasher = Arc::new(PasswordHasher::new());
    let auth = Authenticator::new(
        Arc::clone(&store),
        Arc::clone(&keys),
        Arc::clone(&hasher),
        owner,
    )
    .with_email_codes(&format!("mail@{DOMAIN}"));
    let source = SavedRelaySource::new(
        Arc::clone(&store),
        Arc::clone(&keys),
        (HOST, Arc::clone(&roots)),
    );
    let relay = RelayDesk::new(DeskParts {
        source,
        store: Arc::clone(&store),
        keys: Arc::clone(&keys),
        https: HttpsClient::new(&roots, QUOTA_LIMITS),
        owner: owner.to_owned(),
        code_sender: format!("mail@{DOMAIN}"),
        hostname: HOST.to_owned(),
    });
    let certificate = relay_support::tls_support::certificate(directory, HOST);
    let tls = TlsSource::from_pem(&certificate.chain, &certificate.key).expect("tls");
    let monitor = Monitor::new(MonitorParts {
        store: Arc::clone(&store),
        relay: relay.clone(),
        tls: Arc::new(tls),
        data_directory: directory.to_owned(),
        backups: false,
    });
    let dns_setup = DnsSetup::new(SetupParts {
        store: Arc::clone(&store),
        keys: Arc::clone(&keys),
        relay: relay.clone(),
        https: HttpsClient::new(&roots, QUOTA_LIMITS),
        mail_host: HOST.to_owned(),
    });
    let (stop, _) = watch::channel(false);
    let dashboard = Dashboard {
        assets,
        auth,
        mailboxes: Mailboxes::new(Arc::clone(&store), Arc::clone(&hasher)),
        relay,
        forwarding: ForwardingDesk::new(Arc::clone(&store)),
        domains: DomainsDesk::new(
            Arc::clone(&store),
            Arc::clone(&dns) as Arc<dyn DomainDns>,
            (DOMAIN, HOST),
        ),
        dns_setup,
        site_setup: None,
        monitor,
        recovery: RecoveryDesk::new(Arc::clone(&store), Arc::clone(&keys)),
        backups: BackupsDesk::new(Arc::clone(&store)),
        hostname: HOST.to_owned(),
        webmail: Some(webmail(
            (directory, HOST),
            (&store, &keys),
            (hasher, stop.subscribe()),
        )),
    };
    Parts {
        dashboard,
        store,
        keys,
        dns,
        stop,
    }
}

/// The webmail over the test store, sending through a real submission into the store.
/// The webmail over a store, sending through a real submission into it, by the name `host`.
pub fn webmail(
    (directory, host): (&Path, &str),
    (store, keys): (&Arc<Mutex<Store>>, &Arc<SecretKeys>),
    (hasher, stopping): (Arc<PasswordHasher>, watch::Receiver<bool>),
) -> Webmail {
    let hasher_for_settings = Arc::clone(&hasher);
    let sign_in = SignIn::new(Arc::clone(store), hasher);
    let changes = Changes::new();
    let storage = Storage {
        store: Arc::clone(store),
        spool_directory: &directory.join("spool"),
        changes: changes.clone(),
    };
    let settings = SubmissionSettings {
        hostname: host.to_owned(),
        postmaster: Address::parse(&format!("mail@{DOMAIN}")).expect("postmaster"),
        rate: RateLimits::default(),
    };
    let submission = Submission::new(storage, sign_in.clone(), settings).expect("submission");
    Webmail::new(WebmailParts {
        store: Arc::clone(store),
        keys: Arc::clone(keys),
        sign_in,
        mailboxes: Mailboxes::new(Arc::clone(store), hasher_for_settings),
        submission,
        changes,
        hostname: host.to_owned(),
        stopping,
    })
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

/// Saves `relay` straight into the store: the routes accept only Brevo's host.
pub fn point_at(client: &client::Client, relay: &relay_support::Relay) {
    let sealed = client
        .keys
        .seal(
            relay.settings.password.expose().as_bytes(),
            "relay-credential",
        )
        .expect("seal");
    let api_key = client.keys.seal(b"", "relay-api").expect("seal");
    let change = RelayChange {
        host: &relay.settings.host,
        port: relay.settings.port,
        username: &relay.settings.username,
        credential: &sealed,
        api_key: &api_key,
    };
    client
        .store
        .lock()
        .expect("store")
        .save_relay(&change, 1)
        .expect("save");
}
