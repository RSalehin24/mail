//! Setup mode end to end with the built program (R9 10.2): a server with no site answers on
//! its IP address with the setup form only, keeps the mail ports closed, saves the site with
//! the one-time code, ends with the restart status, and starts again in normal mode.

#![allow(clippy::expect_used)]

#[path = "../../net/tests/certificates/mod.rs"]
mod certificates;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_mailadmin");
const RESTART_STATUS: i32 = 75;

fn free_port() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("address")
}

/// A configuration with no site: data directory, listeners and the certificate to serve.
fn config(directory: &Path, (smtp, web): (SocketAddr, SocketAddr)) -> std::path::PathBuf {
    let path = directory.join("config.toml");
    let text = format!(
        "data_directory = \"{}\"\n[smtp]\nlisten = \"{smtp}\"\n[web]\nlisten = \"{web}\"\n\
         [tls]\ncertificate = \"{}\"\nkey = \"{}\"\n",
        directory.join("data").display(),
        directory.join("chain.pem").display(),
        directory.join("key.pem").display()
    );
    std::fs::write(&path, text).expect("config");
    path
}

/// One raw HTTP/1.1 exchange over TLS, trusting only `chain`.
fn exchange(address: SocketAddr, chain: &[u8], request: &str) -> String {
    use rustls::pki_types::pem::PemObject;
    let mut roots = rustls::RootCertStore::empty();
    for certificate in rustls::pki_types::CertificateDer::pem_slice_iter(chain) {
        roots.add(certificate.expect("certificate")).expect("root");
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from("mail.example.com").expect("name");
    let connection = rustls::ClientConnection::new(Arc::new(tls), name).expect("client");
    let socket = TcpStream::connect(address).expect("connect");
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    let mut stream = rustls::StreamOwned::new(connection, socket);
    stream.write_all(request.as_bytes()).expect("request");
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply);
    String::from_utf8_lossy(&reply).into_owned()
}

fn get(host: &str, path: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
}

fn post(host: &str, path: &str, body: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: https://{host}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Starts `serve` and waits until `address` answers.
fn start(config: &Path, address: SocketAddr) -> Child {
    let child = Command::new(PROGRAM)
        .args(["serve", "--config"])
        .arg(config)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("serve");
    let deadline = Instant::now() + Duration::from_secs(15);
    while TcpStream::connect(address).is_err() {
        assert!(Instant::now() < deadline, "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    child
}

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
fn a_new_server_is_set_up_on_its_address_and_restarts_into_normal_mode() {
    let directory = tempfile::tempdir().expect("directory");
    // [tls] holds a 1-day certificate; the data directory keeps a 90-day one, which is served.
    let short = certificates::certificate(directory.path(), "mail.example.com");
    assert!(!short.key.is_empty());
    let (smtp, web) = (free_port(), free_port());
    let path = config(directory.path(), (smtp, web));
    let data = directory.path().join("data");
    std::fs::create_dir_all(&data).expect("data");
    let bootstrap = Command::new(PROGRAM)
        .arg("bootstrap")
        .arg(&data)
        .output()
        .expect("bootstrap");
    assert!(bootstrap.status.success(), "{bootstrap:?}");
    std::fs::create_dir_all(data.join("tls")).expect("tls directory");
    let pair = certificates::certificate_for_days(&data.join("tls"), ("mail.example.com", 90));
    let token = String::from_utf8_lossy(&bootstrap.stdout)
        .lines()
        .last()
        .expect("token")
        .trim()
        .to_owned();

    let mut child = start(&path, web);
    // Reached by its IP: the status says setup is needed; other API routes wait; mail is closed.
    let ip = "203.0.113.7";
    let status = exchange(web, &pair.chain, &get(ip, "/api/status"));
    assert!(
        status.starts_with("HTTP/1.1 200") && status.contains("site_required"),
        "{status}"
    );
    let other = exchange(web, &pair.chain, &get(ip, "/api/accounts"));
    assert!(
        other.starts_with("HTTP/1.1 503") && other.contains("setup_required"),
        "{other}"
    );
    assert!(
        TcpStream::connect(smtp).is_err(),
        "SMTP stays closed during setup"
    );
    assert!(data.join("setup-fingerprint").is_file());

    // A wrong code, or a request from another site, saves nothing.
    let site = |code: &str| {
        format!(
            r#"{{"token":"{code}","owner":"owner@example.org","domain":"example.com","postmaster":"mail"}}"#
        )
    };
    let denied = exchange(
        web,
        &pair.chain,
        &post(ip, "/api/setup/site", &site("wrong")),
    );
    assert!(
        denied.starts_with("HTTP/1.1 403") && denied.contains("setup_denied"),
        "{denied}"
    );
    let forged = post(ip, "/api/setup/site", &site(&token)).replace(
        &format!("Origin: https://{ip}"),
        "Origin: https://evil.example",
    );
    assert!(exchange(web, &pair.chain, &forged).starts_with("HTTP/1.1 403"));

    let saved = exchange(
        web,
        &pair.chain,
        &post(ip, "/api/setup/site", &site(&token)),
    );
    assert!(
        saved.starts_with("HTTP/1.1 200") && saved.contains("restarting"),
        "{saved}"
    );
    assert_eq!(
        exit_code(&mut child),
        Some(RESTART_STATUS),
        "the restart status"
    );

    // Started again: normal mode, mail open, the dashboard on its own name only.
    let mut child = start(&path, web);
    let deadline = Instant::now() + Duration::from_secs(15);
    while TcpStream::connect(smtp).is_err() {
        assert!(Instant::now() < deadline, "SMTP opens in normal mode");
        std::thread::sleep(Duration::from_millis(50));
    }
    let health = exchange(web, &pair.chain, &get("mail.example.com", "/api/health"));
    assert!(health.starts_with("HTTP/1.1 200"), "{health}");
    // Not finished yet: still reached by the IP address, and the site is no longer asked for.
    let by_ip = exchange(web, &pair.chain, &get(ip, "/api/status"));
    assert!(
        by_ip.starts_with("HTTP/1.1 200") && !by_ip.contains("site_required"),
        "{by_ip}"
    );
    child.kill().expect("stop");
    let _ = child.wait();
}
