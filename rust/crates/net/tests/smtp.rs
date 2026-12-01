//! The port 25 listener over real loopback sockets: limits, timeouts and TLS.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailadmin_net::{
    ConnectionLimits, Delivery, Incoming, SmtpServer, SmtpSettings, Timeouts, TlsSource,
};
use mailadmin_smtp::{Envelope, Limits, Reply};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore, SupportedProtocolVersion};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};
use tokio_rustls::TlsConnector;

type Stored = Arc<Mutex<Vec<(Envelope, Vec<u8>)>>>;

#[derive(Clone, Default)]
struct Memory(Stored);

struct Pending {
    stored: Stored,
    envelope: Envelope,
    data: Vec<u8>,
}

impl Delivery for Memory {
    type Message = Pending;

    async fn recipient(&self, address: &str) -> Result<(), Reply> {
        if address.starts_with("nobody") {
            Err(Reply::new(550, "5.1.1 no such user"))
        } else {
            Ok(())
        }
    }

    async fn begin(&self, envelope: Envelope, _peer: IpAddr) -> Pending {
        Pending {
            stored: Arc::clone(&self.0),
            envelope,
            data: Vec::new(),
        }
    }
}

impl Incoming for Pending {
    async fn write(&mut self, data: Vec<u8>) {
        self.data.extend_from_slice(&data);
    }

    async fn finish(self) -> Reply {
        let mut stored = self.stored.lock().expect("lock");
        stored.push((self.envelope, self.data));
        Reply::new(250, "2.0.0 stored")
    }
}

struct Certificate {
    chain: Vec<u8>,
    key: Vec<u8>,
}

/// A throwaway self-signed certificate; no private key is kept in the repository.
fn certificate(directory: &Path, name: &str) -> Certificate {
    let (chain, key) = (directory.join("chain.pem"), directory.join("key.pem"));
    let status = Command::new("/usr/bin/openssl")
        .args(["req", "-x509", "-newkey", "ec", "-nodes", "-days", "1"])
        .args(["-pkeyopt", "ec_paramgen_curve:prime256v1"])
        .args(["-subj", &format!("/CN={name}")])
        .args(["-addext", &format!("subjectAltName=DNS:{name}")])
        .args(["-addext", "basicConstraints=critical,CA:FALSE"])
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&chain)
        .stderr(std::process::Stdio::null())
        .status()
        .expect("run openssl");
    assert!(status.success());
    Certificate {
        chain: std::fs::read(chain).expect("chain"),
        key: std::fs::read(key).expect("key"),
    }
}

fn settings() -> SmtpSettings {
    SmtpSettings {
        hostname: "mail.example.org".to_owned(),
        limits: Limits::default(),
        connections: ConnectionLimits {
            total: 3,
            per_client: 2,
        },
        timeouts: Timeouts {
            greeting_delay: Duration::from_millis(50),
            command: Duration::from_millis(700),
            data: Duration::from_millis(900),
            session: Duration::from_secs(60),
        },
        drain: Duration::from_millis(300),
    }
}

struct Running {
    address: SocketAddr,
    stored: Stored,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

async fn start(tls: Option<Arc<TlsSource>>) -> Running {
    start_with(settings(), tls).await
}

async fn start_with(settings: SmtpSettings, tls: Option<Arc<TlsSource>>) -> Running {
    let memory = Memory::default();
    let stored = Arc::clone(&memory.0);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let (stop, stopped) = oneshot::channel();
    let server = SmtpServer::new(settings, memory, tls);
    let task = tokio::spawn(server.serve(listener, async {
        let _ = stopped.await;
    }));
    Running {
        address,
        stored,
        stop: Some(stop),
        task,
    }
}

/// Reads one reply, following continuation lines; empty when the server has closed.
async fn reply<S: AsyncRead + Unpin>(stream: &mut BufReader<S>) -> String {
    let mut text = String::new();
    loop {
        let mut line = String::new();
        let read = timeout(Duration::from_secs(5), stream.read_line(&mut line))
            .await
            .expect("reply in time");
        if read.unwrap_or(0) == 0 {
            return text;
        }
        text.push_str(&line);
        if line.as_bytes().get(3) != Some(&b'-') {
            return text;
        }
    }
}

async fn ask<S>(stream: &mut BufReader<S>, bytes: &str) -> String
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    stream.write_all(bytes.as_bytes()).await.expect("write");
    reply(stream).await
}

async fn greeted(address: SocketAddr) -> BufReader<TcpStream> {
    let mut stream = BufReader::new(TcpStream::connect(address).await.expect("connect"));
    assert!(reply(&mut stream).await.starts_with("220 "));
    stream
}

#[tokio::test]
async fn a_message_sent_over_the_network_arrives_whole() {
    let server = start(None).await;
    let mut client = greeted(server.address).await;
    assert!(ask(&mut client, "EHLO c\r\n").await.contains("PIPELINING"));
    assert!(
        ask(&mut client, "MAIL FROM:<a@b>\r\n")
            .await
            .starts_with("250")
    );
    assert!(
        ask(&mut client, "RCPT TO:<nobody@x>\r\n")
            .await
            .starts_with("550")
    );
    assert!(
        ask(&mut client, "RCPT TO:<u@x>\r\n")
            .await
            .starts_with("250")
    );
    assert!(ask(&mut client, "DATA\r\n").await.starts_with("354"));
    let body = "x".repeat(900) + "\r\n";
    let sent = body.repeat(100);
    assert!(
        ask(&mut client, &format!("{sent}.\r\n"))
            .await
            .starts_with("250")
    );
    assert!(ask(&mut client, "QUIT\r\n").await.starts_with("221"));
    assert_eq!(reply(&mut client).await, "");

    let stored = server.stored.lock().expect("lock");
    let (envelope, data) = stored.first().expect("message");
    assert_eq!(envelope.recipients, ["u@x"]);
    assert_eq!(data, sent.as_bytes());
}

#[tokio::test]
async fn a_client_that_talks_before_the_greeting_is_turned_away() {
    let server = start(None).await;
    let mut client = BufReader::new(TcpStream::connect(server.address).await.expect("connect"));
    client.write_all(b"EHLO eager\r\n").await.expect("write");
    assert!(reply(&mut client).await.starts_with("554"));
}

#[tokio::test]
async fn a_command_that_trickles_in_times_out() {
    let server = start(None).await;
    let mut client = greeted(server.address).await;
    let started = tokio::time::Instant::now();
    // One byte every 100 ms would keep a per-read timeout alive for ever.
    for byte in b"EHLO very.slow.client.example.org" {
        if client.write_all(&[*byte]).await.is_err() {
            break;
        }
        if started.elapsed() > Duration::from_millis(800) {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    assert!(reply(&mut client).await.starts_with("421"));
}

#[tokio::test]
async fn a_message_that_never_ends_times_out_and_is_not_stored() {
    let server = start(None).await;
    let mut client = greeted(server.address).await;
    ask(&mut client, "EHLO c\r\n").await;
    ask(&mut client, "MAIL FROM:<a@b>\r\n").await;
    ask(&mut client, "RCPT TO:<u@x>\r\n").await;
    ask(&mut client, "DATA\r\n").await;
    client
        .write_all(b"half a message\r\n")
        .await
        .expect("write");
    assert!(reply(&mut client).await.starts_with("421"));
    assert!(server.stored.lock().expect("lock").is_empty());
}

#[tokio::test]
async fn a_connection_cannot_hold_its_slot_for_ever() {
    let mut settings = settings();
    settings.timeouts.session = Duration::from_millis(900);
    let server = start_with(settings, None).await;
    let mut client = greeted(server.address).await;
    ask(&mut client, "EHLO c\r\n").await;
    // Each command arrives well inside the command timeout.
    let mut last = String::new();
    for _ in 0..8 {
        sleep(Duration::from_millis(200)).await;
        if client.write_all(b"NOOP\r\n").await.is_err() {
            break;
        }
        last = reply(&mut client).await;
        if !last.starts_with("250") {
            break;
        }
    }
    assert!(last.starts_with("421"), "{last}");
}

#[tokio::test]
async fn connections_over_the_limit_are_refused_and_slots_return() {
    let server = start(None).await;
    let first = greeted(server.address).await;
    let _second = greeted(server.address).await;
    let mut third = BufReader::new(TcpStream::connect(server.address).await.expect("connect"));
    assert!(reply(&mut third).await.starts_with("421"));
    drop(first);
    sleep(Duration::from_millis(200)).await;
    greeted(server.address).await;
}

#[tokio::test]
async fn shutting_down_stops_accepting_and_ends_within_the_grace_period() {
    let mut server = start(None).await;
    let _open = greeted(server.address).await;
    server
        .stop
        .take()
        .expect("sender")
        .send(())
        .expect("running");
    timeout(Duration::from_secs(3), &mut server.task)
        .await
        .expect("stopped")
        .expect("no panic");
    assert!(TcpStream::connect(server.address).await.is_err());
}

fn connector(chain: &[u8], version: &'static SupportedProtocolVersion) -> TlsConnector {
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(chain) {
        roots.add(certificate.expect("certificate")).expect("add");
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[version])
        .expect("version")
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

async fn upgrade(
    client: BufReader<TcpStream>,
    connector: &TlsConnector,
) -> std::io::Result<BufReader<tokio_rustls::client::TlsStream<TcpStream>>> {
    let name = ServerName::try_from("mail.example.org").expect("name");
    assert!(client.buffer().is_empty());
    let stream = connector.connect(name, client.into_inner()).await?;
    Ok(BufReader::new(stream))
}

#[tokio::test]
async fn starttls_works_with_tls_1_2_and_1_3_and_the_certificate_can_be_replaced() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let old = certificate(directory.path(), "mail.example.org");
    let tls = Arc::new(TlsSource::from_pem(&old.chain, &old.key).expect("tls"));
    let server = start(Some(Arc::clone(&tls))).await;

    for version in [&rustls::version::TLS12, &rustls::version::TLS13] {
        let mut client = greeted(server.address).await;
        assert!(ask(&mut client, "EHLO c\r\n").await.contains("STARTTLS"));
        assert!(ask(&mut client, "STARTTLS\r\n").await.starts_with("220"));
        let mut secure = upgrade(client, &connector(&old.chain, version))
            .await
            .expect("handshake");
        let extensions = ask(&mut secure, "EHLO c\r\n").await;
        assert!(!extensions.contains("STARTTLS"), "{extensions}");
        assert!(ask(&mut secure, "QUIT\r\n").await.starts_with("221"));
    }

    let new = certificate(directory.path(), "mail.example.org");
    assert!(tls.replace(b"junk", &new.key).is_err());
    assert!(tls.replace(&new.chain, &old.key).is_err());
    tls.replace(&new.chain, &new.key).expect("replace");
    for (chain, trusted) in [(&old.chain, false), (&new.chain, true)] {
        let mut client = greeted(server.address).await;
        ask(&mut client, "EHLO c\r\n").await;
        ask(&mut client, "STARTTLS\r\n").await;
        let handshake = upgrade(client, &connector(chain, &rustls::version::TLS13)).await;
        assert_eq!(handshake.is_ok(), trusted);
    }
}

#[tokio::test]
async fn plaintext_pushed_in_behind_starttls_is_never_executed() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let pair = certificate(directory.path(), "mail.example.org");
    let tls = Arc::new(TlsSource::from_pem(&pair.chain, &pair.key).expect("tls"));
    let server = start(Some(tls)).await;
    let mut client = greeted(server.address).await;
    ask(&mut client, "EHLO c\r\n").await;
    let ready = ask(&mut client, "STARTTLS\r\nMAIL FROM:<injected@b>\r\n").await;
    assert!(ready.starts_with("220"));
    // Either the injected bytes were dropped and the handshake works, or they broke it.
    let handshake = upgrade(client, &connector(&pair.chain, &rustls::version::TLS13)).await;
    if let Ok(mut secure) = handshake {
        assert!(ask(&mut secure, "EHLO c\r\n").await.starts_with("250"));
        // Had the injected MAIL run, this one would be "sender already given".
        assert!(
            ask(&mut secure, "MAIL FROM:<a@b>\r\n")
                .await
                .starts_with("250")
        );
        let mut rest = Vec::new();
        let _ = timeout(Duration::from_millis(100), secure.read_to_end(&mut rest)).await;
        assert!(rest.is_empty());
    }
    assert!(server.stored.lock().expect("lock").is_empty());
}
