//! A scripted relay on loopback with a certificate the client trusts.

#![allow(dead_code)]

// The TLS helpers load the certificates, so a test crate that has both loads them once.
#[allow(dead_code)]
#[path = "../tls_support/mod.rs"]
pub mod tls_support;

use std::sync::Arc;
use std::time::Duration;

use mailadmin_core::Secret;
use mailadmin_net::{RelaySettings, RelayTimeouts, TlsSource};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};
use tls_support::certificate;
use tokio::io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// How the scripted relay behaves.
#[derive(Clone, Copy, Default)]
pub struct Script {
    pub no_starttls: bool,
    pub inject_after_starttls: bool,
    pub silent: bool,
    /// `DATA` is refused with `554`.
    pub refuse_data: bool,
    /// A `250` follows the `354` before any data is sent.
    pub early_reply: bool,
    /// `AUTH` is answered with a `334` challenge instead of success.
    pub auth_challenge: bool,
    /// The `EHLO` reply after TLS mixes codes.
    pub mixed_codes: bool,
}

/// What the relay received.
#[derive(Default, Debug)]
pub struct Transcript {
    pub commands: Vec<String>,
    pub data: Vec<Vec<u8>>,
}

pub struct Relay {
    pub settings: RelaySettings,
    pub done: JoinHandle<Transcript>,
}

/// A relay on loopback whose certificate names `certified`; the client trusts that certificate.
pub async fn relay(script: Script, certified: &str) -> Relay {
    relay_serving(script, certified, 1).await
}

/// A relay that serves `connections` connections one after another; the transcript holds
/// them all, in order.
pub async fn relay_serving(script: Script, certified: &str, connections: usize) -> Relay {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    serve_relay(listener, script, (certified, connections))
}

/// The same on a listener the caller bound (the UI fixture's stand-in for Brevo on 587).
pub fn serve_relay(
    listener: TcpListener,
    script: Script,
    (certified, connections): (&str, usize),
) -> Relay {
    let directory = tempfile::tempdir().expect("directory");
    let pair = certificate(directory.path(), certified);
    let tls = Arc::new(TlsSource::from_pem(&pair.chain, &pair.key).expect("tls"));
    let port = listener.local_addr().expect("address").port();
    let done = tokio::spawn(async move {
        let mut all = Transcript::default();
        for _ in 0..connections {
            let one = serve(&listener, Arc::clone(&tls), script).await;
            all.commands.extend(one.commands);
            all.data.extend(one.data);
        }
        all
    });
    let settings = RelaySettings {
        host: "localhost".to_owned(),
        port,
        hello: "mail.rsalehin24.me".to_owned(),
        username: "relay-user@example.com".to_owned(),
        password: Secret::new("relay-key".to_owned()),
        tls: trusting(&pair.chain),
        timeouts: RelayTimeouts {
            connect: Duration::from_secs(5),
            reply: Duration::from_millis(500),
            data: Duration::from_secs(5),
        },
    };
    Relay { settings, done }
}

fn trusting(chain: &[u8]) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(chain) {
        roots.add(certificate.expect("certificate")).expect("add");
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

async fn serve(listener: &TcpListener, tls: Arc<TlsSource>, script: Script) -> Transcript {
    let mut transcript = Transcript::default();
    let (tcp, _) = listener.accept().await.expect("accept");
    if script.silent {
        tokio::time::sleep(Duration::from_secs(5)).await;
        return transcript;
    }
    let mut plain = BufReader::new(tcp);
    say(&mut plain, "220 relay.test ESMTP\r\n").await;
    transcript.commands.push(line(&mut plain).await);
    if script.no_starttls {
        say(&mut plain, "250-relay.test\r\n250 AUTH PLAIN\r\n").await;
        let next = line(&mut plain).await;
        if !next.is_empty() {
            transcript.commands.push(next);
        }
        return transcript;
    }
    say(
        &mut plain,
        "250-relay.test\r\n250-PIPELINING\r\n250 STARTTLS\r\n",
    )
    .await;
    transcript.commands.push(line(&mut plain).await);
    let ready = if script.inject_after_starttls {
        "220 go ahead\r\n250-injected\r\n"
    } else {
        "220 go ahead\r\n"
    };
    say(&mut plain, ready).await;
    let Ok(secure) = tls.acceptor().accept(plain.into_inner()).await else {
        return transcript;
    };
    converse(BufReader::new(secure), &mut transcript, script).await;
    transcript
}

async fn converse<S>(mut stream: BufReader<S>, transcript: &mut Transcript, script: Script)
where
    S: tokio::io::AsyncRead + AsyncWrite + Unpin,
{
    loop {
        let command = line(&mut stream).await;
        if command.is_empty() {
            return;
        }
        transcript.commands.push(command.clone());
        let upper = command.to_ascii_uppercase();
        let answer = if upper.starts_with("EHLO") && script.mixed_codes {
            "250-relay.test\r\n550 AUTH PLAIN\r\n"
        } else if upper.starts_with("EHLO") {
            "250-relay.test\r\n250 AUTH LOGIN PLAIN\r\n"
        } else if upper.starts_with("MAIL") && command.contains("<refused@") {
            "550 5.7.1 sender not allowed\r\n"
        } else if upper.starts_with("RCPT") && command.contains("<temp@") {
            "451 4.3.0 try later\r\n"
        } else if upper.starts_with("RCPT") && command.contains("<gone@") {
            "550 5.1.1 no such user\r\n"
        } else if upper.starts_with("DATA") && script.refuse_data {
            "554 5.5.1 no valid recipients\r\n"
        } else if upper.starts_with("DATA") && script.early_reply {
            "354 go on\r\n250 early\r\n"
        } else if upper.starts_with("DATA") {
            say(&mut stream, "354 go on\r\n").await;
            transcript.data.push(message(&mut stream).await);
            "250 2.0.0 queued\r\n"
        } else if upper.starts_with("QUIT") {
            say(&mut stream, "221 bye\r\n").await;
            return;
        } else if upper.starts_with("AUTH") && script.auth_challenge {
            "334 \r\n"
        } else if upper.starts_with("AUTH") {
            "235 2.7.0 signed in\r\n"
        } else {
            "250 ok\r\n"
        };
        say(&mut stream, answer).await;
    }
}

async fn say<S: tokio::io::AsyncRead + AsyncWrite + Unpin>(stream: &mut BufReader<S>, text: &str) {
    stream
        .get_mut()
        .write_all(text.as_bytes())
        .await
        .expect("write");
}

async fn line<S: tokio::io::AsyncRead + Unpin>(stream: &mut BufReader<S>) -> String {
    let mut line = String::new();
    let _ = stream.read_line(&mut line).await;
    line.trim_end().to_owned()
}

/// The data up to the closing dot, exactly as sent.
async fn message<S: tokio::io::AsyncRead + Unpin>(stream: &mut BufReader<S>) -> Vec<u8> {
    let mut data = Vec::new();
    loop {
        let mut line = Vec::new();
        stream.read_until(b'\n', &mut line).await.expect("read");
        if line == b".\r\n" || line.is_empty() {
            return data;
        }
        data.extend(line);
    }
}
