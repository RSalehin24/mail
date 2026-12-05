//! The synthetic dashboard `make browser` drives (01-FRONTEND sections 3.3 and 6.8): the real
//! router and the built UI over HTTPS on `localhost:8765`, with a throwaway certificate, DNS
//! answers read from `build/fixture-dns.json` on every lookup (no network), and seeded data.
//! It writes `build/ui-fixture.json` (password, TOTP secret, recovery codes, certificate).
//! Outgoing mail goes to a fake Brevo on `127.0.0.1:587` (the scripted relay of the Rust tests,
//! with a throwaway certificate for `smtp-relay.brevo.com` that only this fixture trusts); the
//! run must be inside `tools/browser_sandbox.sh`, whose private `/etc/hosts` points that name
//! here and which has no network, so nothing reaches the real Brevo (D-222). With `--preview`
//! (`tools/preview.sh`, D-225) it serves the owner's own browser instead: the network is shared,
//! the private `/etc/hosts` still points Brevo's name here, and no fake listens on 587, so relay
//! tests fail and nothing is sent. Loopback only; never a production entry point.

#![allow(clippy::expect_used, clippy::print_stdout, clippy::print_stderr)]

#[path = "../tests/support/mod.rs"]
mod support;
#[path = "ui_fixture_parts/webmail_seed.rs"]
mod webmail_seed;

use std::net::ToSocketAddrs as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, header::CONTENT_LENGTH};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::Response;
use mailadmin_core::{Address, Secret};
use mailadmin_net::{Answer, DomainDns, Lookup, TlsSource};
use mailadmin_store::{BackupRun, RecoveryPolicy, SnapshotRow};
use mailadmin_web::TotpSecret;
use mailadmin_web::dns_setup::{ApiAddresses, DnsSetup, SetupParts};
use mailadmin_web::domains::DomainsDesk;
use mailadmin_web::http::{Assets, Boundary, BoundaryLimits, HttpsServer, HttpsSettings, router};
use mailadmin_web::mailboxes::Creation;
use mailadmin_web::monitor::{Monitor, MonitorParts};
use mailadmin_web::site_setup::{SiteSetup, SiteSetupParts};
use serde_json::{Value, json};

const HOST: &str = "localhost:8765";
const ORIGIN: &str = "https://localhost:8765";
const LISTEN: &str = "127.0.0.1:8765";
/// The webmail (R9 10.5) by its own name: the same server state, a second port.
const WEBMAIL_HOST: &str = "localhost:8766";
const WEBMAIL_LISTEN: &str = "127.0.0.1:8766";
/// The mailbox that must set up two-step sign-in at its next sign-in (D-264).
const REQUIRED_MAILBOX: &str = "salehin";
/// The mailbox the webmail checks sign in to.
const WEBMAIL_ADDRESS: &str = "mail@rsalehin24.me";
/// The address the UI signs in with (`adminEmail` in `frontend/src/api.ts`).
const OWNER: &str = "rsalehin24@gmail.com";
const PRIMARY: &str = "rsalehin24.me";
const MAIL_HOST: &str = "mail.rsalehin24.me";
const PASSWORD: &str = "a long dashboard password";
const MAILBOX_PASSWORD: &str = "synthetic mailbox password";
const MAILBOXES: [&str; 8] = [
    "cloud",
    "demo_user.library",
    "dev_01",
    "dev_02",
    "library",
    "mail",
    "reyan",
    "salehin",
];
const PROTECTED: usize = 14;
const SNAPSHOTS: i64 = 125;
const DAY: i64 = 86_400;
/// The relay the UI always saves (`frontend/src/SettingsView.tsx`).
const BREVO: &str = "smtp-relay.brevo.com";
const BREVO_PORT: u16 = 587;
/// Long enough that the certificate monitor sees no expiry problem.
const CERTIFICATE_DAYS: u32 = 90;

/// DNS answers from a JSON file (`{"name": {"mx": [...], "txt": [...], "cname": [...]}}`),
/// read again for every lookup so the browser run can change them.
#[derive(Debug)]
struct FileDns(PathBuf);

impl FileDns {
    fn answer<'a>(&self, name: &str, kind: &str) -> Answer<'a> {
        let table: Value = std::fs::read(&self.0)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null);
        let found = table
            .get(name)
            .and_then(|records| records.get(kind))
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            });
        Box::pin(async move { found.map_or(Lookup::Missing, Lookup::Found) })
    }
}

impl DomainDns for FileDns {
    fn mx<'a>(&'a self, name: &'a str) -> Answer<'a> {
        self.answer(name, "mx")
    }

    fn txt<'a>(&'a self, name: &'a str) -> Answer<'a> {
        self.answer(name, "txt")
    }

    fn cname<'a>(&'a self, name: &'a str) -> Answer<'a> {
        self.answer(name, "cname")
    }
}

/// Preview only (D-231): the fixed code the owner types as the second step. The fixture swaps in
/// the authenticator's current code, so the server's own rules (30-second steps, each step used
/// once) stay as they are.
const PREVIEW_CODE: &str = "000000";
const FACTOR_PATHS: [&str; 2] = ["/api/2fa/verify", "/api/security/reauth/verify"];
const FACTOR_BODY_LIMIT: usize = 64 * 1024;
const TOTP_STEP_SECONDS: i64 = 30;

struct PreviewCode {
    secret: TotpSecret,
    last_step: std::sync::Mutex<i64>,
}

impl PreviewCode {
    /// The code of the current step, or of the next one when the current is used (the server
    /// takes one step of clock difference); when both are used it waits for the next step.
    async fn next(&self) -> Option<String> {
        loop {
            if let Some(step) = self.claim()? {
                return self.secret.code(step);
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }

    /// An unused step the server accepts now, if any; `None` outside means the lock failed.
    fn claim(&self) -> Option<Option<i64>> {
        let mut last = self.last_step.lock().ok()?;
        let current = now() / TOTP_STEP_SECONDS;
        let step = current.max(*last + 1);
        if step > current + 1 {
            return Some(None);
        }
        *last = step;
        Some(Some(step))
    }
}

async fn fixed_preview_code(
    State(preview): State<Arc<PreviewCode>>,
    request: Request,
    next: Next,
) -> Response {
    if !FACTOR_PATHS.contains(&request.uri().path()) {
        return next.run(request).await;
    }
    let (mut parts, body) = request.into_parts();
    let bytes = to_bytes(body, FACTOR_BODY_LIMIT)
        .await
        .map(|bytes| bytes.to_vec())
        .unwrap_or_default();
    let body = match fixed_code_body(&bytes) {
        Some(mut fields) => match preview.next().await {
            Some(code) => {
                fields.insert("code".to_owned(), Value::String(code));
                serde_json::to_vec(&fields).unwrap_or(bytes)
            }
            None => bytes,
        },
        None => bytes,
    };
    parts
        .headers
        .insert(CONTENT_LENGTH, HeaderValue::from(body.len()));
    next.run(Request::from_parts(parts, Body::from(body))).await
}

/// The factor body's fields when it carries the fixed code as an authenticator code.
fn fixed_code_body(bytes: &[u8]) -> Option<serde_json::Map<String, Value>> {
    let Value::Object(fields) = serde_json::from_slice(bytes).ok()? else {
        return None;
    };
    let is_fixed = fields.get("factor")?.as_str() == Some("totp")
        && fields.get("code")?.as_str() == Some(PREVIEW_CODE);
    is_fixed.then_some(fields)
}

/// The VM's public address in the fixture (a documentation address).
struct FixedAddress;

impl mailadmin_net::ExternalAddress for FixedAddress {
    fn current(&self) -> mailadmin_net::Pending<'_, std::net::Ipv4Addr> {
        Box::pin(async { Ok(std::net::Ipv4Addr::new(203, 0, 113, 7)) })
    }
}

/// A subdomain only the preview starts with, active and with one mailbox, so the owner sees the
/// top-bar domain switcher (D-227) without adding a domain first.
const PREVIEW_SUBDOMAIN: &str = "news";

/// The primary passes every check; `library` has only MX and DMARC (01 section 6.8). The preview
/// also publishes every record of its subdomain.
fn default_dns(preview: bool) -> Value {
    let mut answers = json!({
        PRIMARY: { "mx": [MAIL_HOST], "txt": ["v=spf1 include:spf.brevo.com ~all"] },
        format!("brevo1._domainkey.{PRIMARY}"): { "cname": ["b1.rsalehin24-me.dkim.brevo.com"] },
        format!("_dmarc.{PRIMARY}"): { "txt": ["v=DMARC1; p=quarantine"] },
        format!("library.{PRIMARY}"): { "mx": [MAIL_HOST] },
    });
    if let (true, Some(map)) = (preview, answers.as_object_mut()) {
        let name = format!("{PREVIEW_SUBDOMAIN}.{PRIMARY}");
        map.insert(
            format!("brevo1._domainkey.{name}"),
            json!({ "cname": ["b1.news-rsalehin24-me.dkim.brevo.com"] }),
        );
        map.insert(
            name,
            json!({ "mx": [MAIL_HOST], "txt": ["v=spf1 include:spf.brevo.com ~all"] }),
        );
    }
    answers
}

fn now() -> i64 {
    support::client::now()
}

fn ui_assets(directory: &Path) -> Arc<Assets> {
    let mut files = Vec::new();
    collect(directory, directory, &mut files);
    Assets::new(files)
}

fn collect(root: &Path, directory: &Path, files: &mut Vec<(String, Vec<u8>)>) {
    for entry in std::fs::read_dir(directory).expect("UI directory: run `make ui`") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            collect(root, &path, files);
        } else {
            let name = path
                .strip_prefix(root)
                .expect("below root")
                .to_string_lossy()
                .into_owned();
            files.push((name, std::fs::read(&path).expect("UI file")));
        }
    }
}

async fn post(app: &axum::Router, path: &str, body: &Value) -> Value {
    let body = body.to_string();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nOrigin: {ORIGIN}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let reply = support::exchange_with(app.clone(), request.as_bytes()).await;
    assert_eq!(reply.status, 200, "{path}: {}", reply.body);
    reply.json()
}

/// What setup leaves for the browser run: the TOTP secret, the 30 s step whose code setup
/// used (a replay is refused, so sign-in must wait for a later one) and the recovery codes.
struct Enrolled {
    secret: String,
    used_step: i64,
    codes: Vec<String>,
}

/// First-run setup with a known password.
async fn set_up(app: &axum::Router, token: &str) -> Enrolled {
    let offer = post(app, "/api/setup", &json!({ "token": token })).await;
    let secret = support::client::text(&offer, "secret");
    let used_step = now() / 30;
    let code = TotpSecret::from_bytes(support::base32(&secret))
        .code(used_step)
        .expect("code");
    let body = json!({ "token": token, "password": PASSWORD, "code": code });
    let done = post(app, "/api/setup", &body).await;
    Enrolled {
        secret,
        used_step,
        codes: support::client::strings(&done, "recovery_codes"),
    }
}

fn seed(parts: &support::Parts) {
    for (index, name) in MAILBOXES.iter().enumerate() {
        let creation = Creation {
            request_id: format!("00000000-0000-4000-8000-{index:012}"),
            address: Address::parse(&format!("{name}@{PRIMARY}")).expect("address"),
            password: Secret::new(MAILBOX_PASSWORD.to_owned()),
            display_name: String::new(),
            notes: String::new(),
        };
        parts
            .dashboard
            .mailboxes
            .create(&creation, now())
            .expect("mailbox");
    }
    let mut policy: RecoveryPolicy = parts.dashboard.recovery.policy().expect("policy");
    policy.protected = (0..PROTECTED)
        .map(|index| {
            (
                format!("protected{index:02}@{PRIMARY}"),
                "Synthetic pagination fixture".to_owned(),
            )
        })
        .collect();
    parts
        .dashboard
        .recovery
        .set_policy(&policy)
        .expect("protected");
    seed_backups(parts);
}

/// The preview's active subdomain and its one mailbox.
async fn seed_preview_subdomain(parts: &support::Parts) {
    let name = format!("{PREVIEW_SUBDOMAIN}.{PRIMARY}");
    let domains = &parts.dashboard.domains;
    domains.add(&name, now()).expect("preview subdomain");
    domains
        .refresh(&name, now())
        .await
        .expect("preview subdomain checks");
    let creation = Creation {
        request_id: "00000000-0000-4000-8000-100000000000".to_owned(),
        address: Address::parse(&format!("hello@{name}")).expect("address"),
        password: Secret::new(MAILBOX_PASSWORD.to_owned()),
        display_name: String::new(),
        notes: String::new(),
    };
    parts
        .dashboard
        .mailboxes
        .create(&creation, now())
        .expect("preview subdomain mailbox");
}

/// Daily snapshots ending now, and one failed run, so the Backups page has history.
fn seed_backups(parts: &support::Parts) {
    let newest = now() - 600;
    let mut store = parts.store.lock().expect("store");
    for day in (0..SNAPSHOTS).rev() {
        let cutoff = newest - day * DAY;
        let id = format!("{cutoff:012}");
        let run = BackupRun {
            id: 0,
            kind: "backup".to_owned(),
            snapshot: id.clone(),
            state: "complete".to_owned(),
            created: cutoff,
            updated: cutoff + 120,
            error: String::new(),
        };
        let snapshot = SnapshotRow {
            id,
            cutoff,
            observed: cutoff + 120,
            verified: true,
            files: 12,
            missing: 0,
        };
        store
            .record_backup(&run, Some(&snapshot))
            .expect("snapshot");
    }
    let failed = BackupRun {
        id: 0,
        kind: "backup".to_owned(),
        snapshot: String::new(),
        state: "failed".to_owned(),
        created: newest - 3600,
        updated: newest - 3540,
        error: "synthetic transfer failure".to_owned(),
    };
    store.record_backup(&failed, None).expect("failed run");
}

/// What the owner needs to sign in to the preview (synthetic, valid until it stops).
fn print_sign_in(report: &Value) {
    let codes = report["recovery_codes"]
        .as_array()
        .map(|codes| {
            codes
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("  ")
        })
        .unwrap_or_default();
    println!(
        "Preview: https://{HOST}  (self-signed: in Chrome choose Advanced, then Proceed)\n\
         Master password: {PASSWORD}\n\
         Second step: {PREVIEW_CODE} (preview only; it never expires),\n\
         or use a recovery code (each works once): {codes}\n\
         Webmail: https://{WEBMAIL_HOST}  as {WEBMAIL_ADDRESS}, password: {MAILBOX_PASSWORD}\n\
         (also {REQUIRED_MAILBOX}@{PRIMARY}, same password: two-step sign-in required, set up at sign-in)\n\
         Fake data only; no mail is sent. Stop with Ctrl+C."
    );
}

fn write_report(path: &Path, report: &Value) {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .expect("report");
    file.write_all(report.to_string().as_bytes())
        .expect("write report");
}

/// Refuses to start unless Brevo's name points at this machine: outside the sandbox the
/// browser run would send through the real Brevo.
fn require_sandbox() {
    let addresses: Vec<_> = (BREVO, BREVO_PORT)
        .to_socket_addrs()
        .map(Iterator::collect)
        .unwrap_or_default();
    let local = !addresses.is_empty() && addresses.iter().all(|address| address.ip().is_loopback());
    assert!(
        local,
        "{BREVO} must resolve to loopback: run `make browser` (tools/browser_sandbox.sh)"
    );
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    require_sandbox();
    let preview = std::env::args().any(|argument| argument == "--preview");
    // A preview cannot take port 587 (shared network, no privilege); its fake only supplies the
    // certificate the relay client trusts, and the relay's connections to 587 are refused.
    let brevo_port = if preview { 0 } else { BREVO_PORT };
    let brevo_listener = tokio::net::TcpListener::bind(("127.0.0.1", brevo_port))
        .await
        .expect("bind the fake Brevo");
    let script = support::relay_support::Script::default();
    let brevo = support::relay_support::serve_relay(brevo_listener, script, (BREVO, usize::MAX));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let build = root.join("build");
    std::fs::create_dir_all(&build).expect("build directory");
    let dns_file = build.join("fixture-dns.json");
    let dns_answers = default_dns(preview);
    std::fs::write(&dns_file, dns_answers.to_string()).expect("fixture DNS");
    let data = tempfile::tempdir().expect("data directory");
    // The relay client trusts only the fake Brevo's certificate.
    let roots = Arc::clone(&brevo.settings.tls);
    let assets = ui_assets(&root.join("frontend/dist"));
    let (mut parts, token) = support::awaiting_setup_for(data.path(), (assets, roots, OWNER));
    parts.dashboard.domains = DomainsDesk::new(
        Arc::clone(&parts.store),
        Arc::new(FileDns(dns_file.clone())),
        (PRIMARY, MAIL_HOST),
    );
    // Automatic DNS (7.15) goes to test doubles of Cloudflare and Brevo, which take any token
    // and key and write what they publish into the fixture's DNS answers.
    let fake = support::fake_apis::Fake {
        dns_file: Some(dns_file.clone()),
        dns_base: dns_answers,
        ..support::fake_apis::Fake::default()
    };
    let doubles = data.path().join("fake-apis");
    std::fs::create_dir_all(&doubles).expect("fake API directory");
    let apis =
        support::fake_apis::serve_fake_apis(&doubles, Arc::new(std::sync::Mutex::new(fake))).await;
    parts.dashboard.dns_setup = DnsSetup::new(SetupParts {
        store: Arc::clone(&parts.store),
        keys: Arc::clone(&parts.keys),
        relay: parts.dashboard.relay.clone(),
        https: mailadmin_net::HttpsClient::new(
            &apis.roots,
            mailadmin_web::relay_desk::QUOTA_LIMITS,
        ),
        mail_host: MAIL_HOST.to_owned(),
    })
    .with_apis(ApiAddresses {
        cloudflare: Some(format!("{}/client/v4", apis.base)),
        brevo: Some(format!("{}/v3", apis.base)),
    });
    let certificate = support::relay_support::tls_support::certificates::certificate_for_days(
        data.path(),
        ("localhost", CERTIFICATE_DAYS),
    );
    let tls = Arc::new(TlsSource::from_pem(&certificate.chain, &certificate.key).expect("tls"));
    // Backups count as configured, so the seeded history is what the Overview judges.
    parts.dashboard.monitor = Monitor::new(MonitorParts {
        store: Arc::clone(&parts.store),
        relay: parts.dashboard.relay.clone(),
        tls: Arc::clone(&tls),
        data_directory: data.path().to_owned(),
        backups: true,
    });
    // A server whose setup is not finished (R9 10.2): the Setup checklist works against the
    // Cloudflare and Brevo doubles and a fixed public address.
    let site = mailadmin_store::SiteSettings {
        primary_domain: PRIMARY.to_owned(),
        mail_host: MAIL_HOST.to_owned(),
        admin_host: format!("admin.{MAIL_HOST}"),
        postmaster: format!("mail@{PRIMARY}"),
        owner: OWNER.to_owned(),
        acme_directory: "off".to_owned(),
        dns_update: false,
        finished: false,
    };
    parts
        .store
        .lock()
        .expect("store")
        .save_site_settings(&site, now())
        .expect("site");
    let (restart, _) = tokio::sync::watch::channel(false);
    parts.dashboard.site_setup = Some(SiteSetup::new(SiteSetupParts {
        store: Arc::clone(&parts.store),
        keys: Arc::clone(&parts.keys),
        dns: parts.dashboard.dns_setup.clone(),
        relay: parts.dashboard.relay.clone(),
        tls: Arc::clone(&tls),
        data_directory: data.path().to_owned(),
        https: mailadmin_net::HttpsClient::new(&apis.roots, mailadmin_net::HttpsLimits::default()),
        address: Arc::new(FixedAddress),
        restart,
    }));
    let app = router(
        Boundary::new(HOST, BoundaryLimits::default()),
        parts.dashboard.clone(),
    );
    let enrolled = set_up(&app, token.expose()).await;
    let app = if preview {
        let code = PreviewCode {
            secret: TotpSecret::from_bytes(support::base32(&enrolled.secret)),
            last_step: std::sync::Mutex::new(enrolled.used_step),
        };
        app.layer(from_fn_with_state(Arc::new(code), fixed_preview_code))
    } else {
        app
    };
    seed(&parts);
    webmail_seed::seed(&parts.store, now());
    // A mailbox whose two-step sign-in the owner requires and the user has not set up (D-264).
    let required = Address::parse(&format!("{REQUIRED_MAILBOX}@{PRIMARY}")).expect("address");
    parts
        .dashboard
        .mailboxes
        .require_two_step(&required, true)
        .expect("require");
    // The webmail names this server as the site does (mail apps connect to it; Message-IDs).
    parts.dashboard.webmail = Some(support::webmail(
        (data.path(), MAIL_HOST),
        (&parts.store, &parts.keys),
        (
            Arc::new(mailadmin_auth::PasswordHasher::new()),
            parts.stop.subscribe(),
        ),
    ));
    // Every domain checked at start, as `serve` does shortly after starting.
    parts.dashboard.domains.check_all(now()).await;
    if preview {
        seed_preview_subdomain(&parts).await;
    }
    let report = json!({
        "scope": "synthetic local fixture only",
        "password": PASSWORD,
        "totp_secret": enrolled.secret,
        "totp_used_step": enrolled.used_step,
        "recovery_codes": enrolled.codes,
        "certificate": String::from_utf8_lossy(&certificate.chain),
        "webmail": {
            "url": format!("https://{WEBMAIL_HOST}"),
            "address": WEBMAIL_ADDRESS,
            "password": MAILBOX_PASSWORD,
            "newsletter": webmail_seed::NEWSLETTER_SUBJECT,
            "product": webmail_seed::PRODUCT_SUBJECT,
            "required": format!("{REQUIRED_MAILBOX}@{PRIMARY}"),
        },
    });
    write_report(&build.join("ui-fixture.json"), &report);
    if preview {
        print_sign_in(&report);
    }
    // Mail sent from the webmail only waits in the queue: no queue worker runs here.
    let webmail = router(
        Boundary::named("admin.invalid", WEBMAIL_HOST, BoundaryLimits::default()),
        parts.dashboard.clone(),
    );
    let webmail_listener = tokio::net::TcpListener::bind(WEBMAIL_LISTEN)
        .await
        .expect("bind 8766");
    let webmail_server = HttpsServer::new(HttpsSettings::default(), webmail, Arc::clone(&tls));
    tokio::spawn(webmail_server.serve(webmail_listener, std::future::pending()));
    let listener = tokio::net::TcpListener::bind(LISTEN)
        .await
        .expect("bind 8765");
    let server = HttpsServer::new(HttpsSettings::default(), app, tls);
    server
        .serve(listener, async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await;
}
