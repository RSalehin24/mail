//! Test doubles of Cloudflare's DNS API and Brevo's sender-domain API (7.15) over HTTPS on
//! `localhost`, for the automatic DNS tests and the UI fixture. Nothing reaches the real APIs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post, put};
use mailadmin_net::TlsSource;
use mailadmin_web::http::{HttpsServer, HttpsSettings};
use rustls::ClientConfig;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject as _;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use super::relay_support::tls_support::certificates;

/// What the doubles hold; `None` credentials accept any non-empty one (the preview).
#[derive(Default)]
pub struct Fake {
    /// Cloudflare: id -> (type, name, content).
    pub records: HashMap<String, (String, String, String)>,
    pub next_id: u64,
    /// Brevo: domain -> authenticated.
    pub domains: HashMap<String, bool>,
    /// Requests that carried a wrong credential.
    pub unauthorized: u32,
    /// The only Cloudflare token accepted.
    pub token: Option<String>,
    /// The only Brevo API key accepted.
    pub api_key: Option<String>,
    /// The UI fixture's DNS answers file, rewritten from `dns_base` plus the records here
    /// after every change, so the preview's checks see what was published.
    pub dns_file: Option<PathBuf>,
    /// The answers the file starts with.
    pub dns_base: Value,
}

/// Writes the fixture's DNS answers: the base answers plus every record held here.
fn sync_dns(fake: &Fake) {
    let Some(file) = &fake.dns_file else {
        return;
    };
    let mut answers = fake.dns_base.clone();
    if let Some(names) = answers.as_object_mut() {
        for (kind, name, content) in fake.records.values() {
            let entry = names.entry(name.clone()).or_insert_with(|| json!({}));
            if let Some(kinds) = entry.as_object_mut() {
                let values = kinds
                    .entry(kind.to_ascii_lowercase())
                    .or_insert_with(|| json!([]));
                if let Some(list) = values.as_array_mut() {
                    list.push(json!(content));
                }
            }
        }
    }
    std::fs::write(file, answers.to_string()).expect("fixture DNS");
}

pub type Shared = Arc<Mutex<Fake>>;

/// Both doubles: their base address and a client configuration that trusts them.
pub struct FakeApis {
    pub base: String,
    pub roots: Arc<ClientConfig>,
}

/// Brevo's records for `domain` in the double, in Brevo's current scheme: the verification
/// TXT and the two DKIM CNAME targets.
pub fn brevo_values(domain: &str) -> (String, String, String) {
    let dashed = domain.replace('.', "-");
    (
        format!("brevo-code:{domain}"),
        format!("b1.{dashed}.dkim.brevo.com"),
        format!("b2.{dashed}.dkim.brevo.com"),
    )
}

fn allowed(fake: &Shared, given: Option<&str>, expected: impl Fn(&Fake) -> Option<String>) -> bool {
    let mut fake = fake.lock().expect("fake");
    let ok = match (expected(&fake), given) {
        (Some(wanted), Some(given)) => wanted == given,
        (None, Some(given)) => !given.is_empty(),
        (_, None) => false,
    };
    if !ok {
        fake.unauthorized += 1;
    }
    ok
}

fn cloudflare_allowed(fake: &Shared, headers: &HeaderMap) -> bool {
    let given = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    allowed(fake, given, |fake| fake.token.clone())
}

fn brevo_allowed(fake: &Shared, headers: &HeaderMap) -> bool {
    let given = headers.get("api-key").and_then(|value| value.to_str().ok());
    allowed(fake, given, |fake| fake.api_key.clone())
}

async fn list_records(
    State(fake): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> (StatusCode, axum::Json<Value>) {
    if !cloudflare_allowed(&fake, &headers) {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(json!({ "success": false })),
        );
    }
    let name = query.get("name").cloned().unwrap_or_default();
    let wanted = query.get("type").cloned();
    let fake = fake.lock().expect("fake");
    let result: Vec<Value> = fake
        .records
        .iter()
        .filter(|(_, (kind, found, _))| *found == name && wanted.as_ref().is_none_or(|wanted| wanted == kind))
        .map(|(id, (kind, found, content))| {
            json!({ "id": id, "type": kind, "name": found, "content": content, "ttl": 1, "proxied": false })
        })
        .collect();
    (
        StatusCode::OK,
        axum::Json(json!({ "success": true, "result": result })),
    )
}

async fn create_record(
    State(fake): State<Shared>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> (StatusCode, axum::Json<Value>) {
    if !cloudflare_allowed(&fake, &headers) {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(json!({ "success": false })),
        );
    }
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let mut fake = fake.lock().expect("fake");
    fake.next_id += 1;
    let id = format!("{:032x}", fake.next_id);
    fake.records
        .insert(id.clone(), (text("type"), text("name"), text("content")));
    sync_dns(&fake);
    (
        StatusCode::OK,
        axum::Json(json!({ "success": true, "result": { "id": id } })),
    )
}

/// `PUT dns_records/{id}`: replaces a record's content (the boot update and setup use it).
async fn update_record(
    State(fake): State<Shared>,
    headers: HeaderMap,
    UrlPath((_, id)): UrlPath<(String, String)>,
    axum::Json(body): axum::Json<Value>,
) -> (StatusCode, axum::Json<Value>) {
    if !cloudflare_allowed(&fake, &headers) {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(json!({ "success": false })),
        );
    }
    let content = body
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let mut fake = fake.lock().expect("fake");
    let Some(record) = fake.records.get_mut(&id) else {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(json!({ "success": false })),
        );
    };
    record.2 = content;
    sync_dns(&fake);
    (
        StatusCode::OK,
        axum::Json(json!({ "success": true, "result": { "id": id } })),
    )
}

async fn delete_record(
    State(fake): State<Shared>,
    headers: HeaderMap,
    UrlPath((_, id)): UrlPath<(String, String)>,
) -> (StatusCode, axum::Json<Value>) {
    if !cloudflare_allowed(&fake, &headers) {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(json!({ "success": false })),
        );
    }
    let mut fake = fake.lock().expect("fake");
    let removed = fake.records.remove(&id);
    sync_dns(&fake);
    match removed {
        Some(_) => (
            StatusCode::OK,
            axum::Json(json!({ "success": true, "result": { "id": id } })),
        ),
        None => (
            StatusCode::NOT_FOUND,
            axum::Json(json!({ "success": false })),
        ),
    }
}

async fn add_domain(
    State(fake): State<Shared>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> StatusCode {
    if !brevo_allowed(&fake, &headers) {
        return StatusCode::UNAUTHORIZED;
    }
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let mut fake = fake.lock().expect("fake");
    if fake.domains.contains_key(&name) {
        return StatusCode::BAD_REQUEST;
    }
    fake.domains.insert(name, false);
    StatusCode::OK
}

async fn read_domain(
    State(fake): State<Shared>,
    headers: HeaderMap,
    UrlPath(name): UrlPath<String>,
) -> (StatusCode, axum::Json<Value>) {
    if !brevo_allowed(&fake, &headers) {
        return (StatusCode::UNAUTHORIZED, axum::Json(json!({})));
    }
    let Some(authenticated) = fake.lock().expect("fake").domains.get(&name).copied() else {
        return (StatusCode::NOT_FOUND, axum::Json(json!({})));
    };
    (
        StatusCode::OK,
        axum::Json(
            json!({ "domain": name, "verified": authenticated, "authenticated": authenticated,
            "dns_records": {
                "brevo_code": { "host_name": "@", "type": "TXT", "value": brevo_values(&name).0, "status": authenticated },
                "dkim1Record": { "host_name": "brevo1._domainkey", "type": "CNAME", "value": brevo_values(&name).1, "status": authenticated },
                "dkim2Record": { "host_name": "brevo2._domainkey", "type": "CNAME", "value": brevo_values(&name).2, "status": authenticated },
                "dmarc_record": { "host_name": "_dmarc", "type": "TXT", "value": "v=DMARC1; p=none", "status": false },
            }}),
        ),
    )
}

/// Authenticates once both Brevo records are published in the fake Cloudflare.
async fn authenticate(
    State(fake): State<Shared>,
    headers: HeaderMap,
    UrlPath(name): UrlPath<String>,
) -> StatusCode {
    if !brevo_allowed(&fake, &headers) {
        return StatusCode::UNAUTHORIZED;
    }
    let mut fake = fake.lock().expect("fake");
    let published = |wanted: &str| {
        fake.records
            .values()
            .any(|(_, _, content)| content == wanted)
    };
    if !(published(&brevo_values(&name).0)
        && published(&brevo_values(&name).1)
        && published(&brevo_values(&name).2))
    {
        return StatusCode::BAD_REQUEST;
    }
    match fake.domains.get_mut(&name) {
        Some(authenticated) => {
            *authenticated = true;
            StatusCode::OK
        }
        None => StatusCode::NOT_FOUND,
    }
}

async fn delete_domain(
    State(fake): State<Shared>,
    headers: HeaderMap,
    UrlPath(name): UrlPath<String>,
) -> StatusCode {
    if !brevo_allowed(&fake, &headers) {
        return StatusCode::UNAUTHORIZED;
    }
    match fake.lock().expect("fake").domains.remove(&name) {
        Some(_) => StatusCode::OK,
        None => StatusCode::NOT_FOUND,
    }
}

/// Serves both doubles on `localhost`, with a certificate made in `directory`.
pub async fn serve_fake_apis(directory: &Path, fake: Shared) -> FakeApis {
    let certificate = certificates::certificate_for_days(directory, ("localhost", 90));
    let tls = Arc::new(TlsSource::from_pem(&certificate.chain, &certificate.key).expect("tls"));
    let app = Router::new()
        .route(
            "/client/v4/zones/{zone}/dns_records",
            get(list_records).post(create_record),
        )
        .route(
            "/client/v4/zones/{zone}/dns_records/{id}",
            axum::routing::delete(delete_record).put(update_record),
        )
        .route("/v3/senders/domains", post(add_domain))
        .route(
            "/v3/senders/domains/{name}",
            get(read_domain).delete(delete_domain),
        )
        .route("/v3/senders/domains/{name}/authenticate", put(authenticate))
        .with_state(fake);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    tokio::spawn(
        HttpsServer::new(HttpsSettings::default(), app, tls)
            .serve(listener, std::future::pending()),
    );
    let mut roots = rustls::RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(&certificate.chain) {
        roots.add(certificate.expect("certificate")).expect("add");
    }
    let config = ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("versions")
    .with_root_certificates(roots)
    .with_no_client_auth();
    FakeApis {
        base: format!("https://localhost:{port}"),
        roots: Arc::new(config),
    }
}

/// A dashboard's store and keys with a `DnsSetup` pointed at both doubles.
pub struct FakeWorld {
    /// The automatic DNS work against the doubles.
    pub setup: mailadmin_web::dns_setup::DnsSetup,
    /// The store, keys and dashboard.
    pub parts: super::Parts,
    /// What the doubles hold.
    pub fake: Shared,
    /// A client configuration that trusts the doubles.
    pub roots: Arc<ClientConfig>,
    _directory: tempfile::TempDir,
}

/// The doubles accepting exactly `(token, api_key)`, and a dashboard whose relay holds
/// `api_key` when `with_brevo_key`.
pub async fn fake_world((token, api_key): (&str, &str), with_brevo_key: bool) -> FakeWorld {
    use mailadmin_core::Secret;
    use mailadmin_web::dns_setup::{ApiAddresses, DnsSetup, SetupParts};
    use mailadmin_web::relay_desk::{QUOTA_LIMITS, RelayInput};
    let directory = tempfile::tempdir().expect("dir");
    let fake: Shared = Arc::new(Mutex::new(Fake {
        token: Some(token.to_owned()),
        api_key: Some(api_key.to_owned()),
        ..Fake::default()
    }));
    let apis = serve_fake_apis(directory.path(), Arc::clone(&fake)).await;
    let data = directory.path().join("data");
    std::fs::create_dir_all(&data).expect("data");
    let (parts, _) = super::awaiting_setup_with(
        &data,
        (
            mailadmin_web::http::Assets::empty(),
            Arc::clone(&apis.roots),
        ),
    );
    if with_brevo_key {
        let input = RelayInput {
            host: "smtp-relay.brevo.com".to_owned(),
            port: 587,
            tls_mode: "starttls".to_owned(),
            username: "owner@example.org".to_owned(),
            credential: Some(Secret::new("smtp-key".to_owned())),
            api_key: Some(Secret::new(api_key.to_owned())),
        };
        parts
            .dashboard
            .relay
            .save(&input, 1_800_000_000)
            .expect("relay");
    }
    let setup = DnsSetup::new(SetupParts {
        store: Arc::clone(&parts.store),
        keys: Arc::clone(&parts.keys),
        relay: parts.dashboard.relay.clone(),
        https: mailadmin_net::HttpsClient::new(&apis.roots, QUOTA_LIMITS),
        mail_host: "mail.rsalehin24.me".to_owned(),
    })
    .with_apis(ApiAddresses {
        cloudflare: Some(format!("{}/client/v4", apis.base)),
        brevo: Some(format!("{}/v3", apis.base)),
    });
    FakeWorld {
        setup,
        parts,
        fake,
        roots: apis.roots,
        _directory: directory,
    }
}
