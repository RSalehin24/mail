//! The built program as a server: it starts from a configuration file, takes a connection and
//! stops cleanly on `SIGTERM`.

#![allow(clippy::expect_used)]

#[path = "../../net/tests/certificates/mod.rs"]
mod certificates;
mod support;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::{Duration, Instant};

use support::{PROGRAM, Server, config};

/// The exit code, once the program has stopped by itself; `None` after ten seconds.
fn exit_code(child: &mut Child) -> Option<i32> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().expect("wait") {
            return status.code();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

#[test]
fn it_serves_smtp_and_stops_on_sigterm() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let config = config(directory.path());
    let mut server = Server::start(&config);

    let stream = TcpStream::connect(server.address("smtp")).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut greeting = String::new();
    reader.read_line(&mut greeting).expect("greeting");
    assert!(greeting.starts_with("220 mail.rsalehin24.me"), "{greeting}");
    (&stream).write_all(b"QUIT\r\n").expect("quit");

    // A second server on the same data directory must refuse to start.
    let second = Command::new(PROGRAM)
        .args(["serve", "--config"])
        .arg(&config)
        .output()
        .expect("run");
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("in use"));

    let killed = Command::new("kill")
        .args(["-TERM", &server.child.id().to_string()])
        .status()
        .expect("kill");
    assert!(killed.success());
    assert_eq!(exit_code(&mut server.child), Some(0));
}

#[test]
fn a_missing_or_wrong_configuration_is_reported() {
    let output = Command::new(PROGRAM)
        .args(["serve", "--config", "/nonexistent/config.toml"])
        .output()
        .expect("run");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot read"));
}

#[test]
fn the_address_update_needs_its_token_before_anything_starts() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let config = config(directory.path());
    let mut text = std::fs::read_to_string(&config).expect("config");
    text.push_str("[dns_update]\nzone_id = \"0123456789abcdef0123456789abcdef\"\n");
    std::fs::write(&config, text).expect("write");
    let credentials = directory.path().join("credentials");
    std::fs::create_dir(&credentials).expect("credentials");
    let serve = |expected: &str| {
        let output = Command::new(PROGRAM)
            .args(["serve", "--config"])
            .arg(&config)
            .env("CREDENTIALS_DIRECTORY", &credentials)
            .output()
            .expect("run");
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{stderr}");
    };
    serve("secrets.toml");
    std::fs::write(credentials.join("secrets.toml"), "").expect("secrets");
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o600);
    std::fs::set_permissions(credentials.join("secrets.toml"), private).expect("mode");
    serve("needs cloudflare_dns_token");
    let dry_run = Command::new(PROGRAM)
        .args(["dns-update", "--config"])
        .arg(&config)
        .args(["--dry-run", "--secrets"])
        .arg(credentials.join("secrets.toml"))
        .output()
        .expect("run");
    assert!(!dry_run.status.success());
    assert!(String::from_utf8_lossy(&dry_run.stderr).contains("needs cloudflare_dns_token"));
}

#[test]
fn restore_mailbox_needs_an_existing_store_and_an_id() {
    let usage = Command::new(PROGRAM)
        .args(["restore-mailbox", "/nonexistent"])
        .output()
        .expect("run");
    assert!(!usage.status.success());
    assert!(String::from_utf8_lossy(&usage.stderr).contains("usage: restore-mailbox"));
    let missing = Command::new(PROGRAM)
        .args([
            "restore-mailbox",
            "/nonexistent",
            "0f8fad5b-d9cb-469f-a165-70867728950e",
        ])
        .output()
        .expect("run");
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("no mail store"));
}

/// Sends one request over TLS to `mail.rsalehin24.me` (trusting only `chain`), naming `host`,
/// and returns the reply.
fn https_get(address: std::net::SocketAddr, chain: &[u8], (host, path): (&str, &str)) -> String {
    use rustls::pki_types::pem::PemObject;
    let mut roots = rustls::RootCertStore::empty();
    for certificate in rustls::pki_types::CertificateDer::pem_slice_iter(chain) {
        roots.add(certificate.expect("certificate")).expect("root");
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from("mail.rsalehin24.me").expect("name");
    let connection = rustls::ClientConnection::new(Arc::new(config), name).expect("client");
    let socket = TcpStream::connect(address).expect("connect");
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    let mut stream = rustls::StreamOwned::new(connection, socket);
    let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).expect("request");
    let mut reply = Vec::new();
    // The server may close without close_notify; what arrived is the reply.
    let _ = stream.read_to_end(&mut reply);
    String::from_utf8_lossy(&reply).into_owned()
}

#[test]
fn it_serves_the_dashboard_over_https() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let pair = certificates::certificate(directory.path(), "mail.rsalehin24.me");
    assert!(!pair.key.is_empty());
    let config = config(directory.path());
    let mut text = std::fs::read_to_string(&config).expect("config");
    text.push_str(&format!(
        "[tls]\ncertificate = \"{}\"\nkey = \"{}\"\n\
         [web]\nlisten = \"127.0.0.1:0\"\nowner = \"owner@example.org\"\n",
        directory.path().join("chain.pem").display(),
        directory.path().join("key.pem").display()
    ));
    std::fs::write(&config, text).expect("config");
    // Without the sealing keys the dashboard refuses to start; `bootstrap` makes them.
    let refused = Command::new(PROGRAM)
        .args(["serve", "--config"])
        .arg(&config)
        .output()
        .expect("run");
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("mailadmin bootstrap"));
    let data = directory.path().join("data");
    let bootstrap = Command::new(PROGRAM)
        .arg("bootstrap")
        .arg(&data)
        .output()
        .expect("bootstrap");
    assert!(bootstrap.status.success(), "{bootstrap:?}");
    let server = Server::start(&config);

    let health = https_get(
        server.address("web"),
        &pair.chain,
        ("mail.rsalehin24.me", "/api/health"),
    );
    assert!(health.starts_with("HTTP/1.1 200"), "{health}");
    assert!(health.ends_with(r#"{"status":"ok"}"#), "{health}");
    // A client route gets the embedded UI's page, or says in JSON that none is embedded
    // (a build without `frontend/dist`).
    let embedded = Command::new(PROGRAM)
        .arg("--print-assets")
        .output()
        .expect("print assets");
    // The dashboard is at admin.mail.<domain>; mail.<domain> belongs to the webmail (R9 10.3).
    let settings = https_get(
        server.address("web"),
        &pair.chain,
        ("admin.mail.rsalehin24.me", "/settings"),
    );
    if embedded.status.success() {
        let listing = String::from_utf8_lossy(&embedded.stdout);
        assert!(
            listing.lines().any(|line| line.ends_with("  index.html")),
            "{listing}"
        );
        assert!(settings.starts_with("HTTP/1.1 200"), "{settings}");
        assert!(settings.contains("cache-control: no-cache"), "{settings}");
        assert!(settings.contains("<div id=\"root\">"), "{settings}");
    } else {
        assert!(settings.starts_with("HTTP/1.1 503"), "{settings}");
        assert!(settings.contains("frontend_unavailable"), "{settings}");
    }
}
