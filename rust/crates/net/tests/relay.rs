//! The relay client against a scripted relay on loopback: STARTTLS, verified TLS, AUTH, the
//! outcome of each recipient, dot-stuffing, and the ways a connection fails.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

#[path = "certificates/mod.rs"]
mod certificates;

use std::sync::Arc;
use std::time::Duration;

use certificates::certificate;
use mailadmin_core::{Address, Secret};
use mailadmin_net::{
    Envelope, Outcome, RelayConnection, RelayError, RelaySettings, RelayTimeouts, TlsSource,
};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// How the scripted relay behaves.
#[derive(Clone, Copy, Default)]
struct Script {
    no_starttls: bool,
    inject_after_starttls: bool,
    silent: bool,
}

/// What the relay received.
#[derive(Default, Debug)]
struct Transcript {
    commands: Vec<String>,
    data: Vec<Vec<u8>>,
}

struct Relay {
    settings: RelaySettings,
    done: JoinHandle<Transcript>,
}

/// A relay on loopback whose certificate names `certified`; the client trusts that certificate.
async fn relay(script: Script, certified: &str) -> Relay {
    let directory = tempfile::tempdir().expect("directory");
    let pair = certificate(directory.path(), certified);
    let tls = Arc::new(TlsSource::from_pem(&pair.chain, &pair.key).expect("tls"));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    let done = tokio::spawn(serve(listener, tls, script));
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

async fn serve(listener: TcpListener, tls: Arc<TlsSource>, script: Script) -> Transcript {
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
    converse(BufReader::new(secure), &mut transcript).await;
    transcript
}

async fn converse<S>(mut stream: BufReader<S>, transcript: &mut Transcript)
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
        let answer = if upper.starts_with("EHLO") {
            "250-relay.test\r\n250 AUTH LOGIN PLAIN\r\n"
        } else if upper.starts_with("RCPT") && command.contains("<temp@") {
            "451 4.3.0 try later\r\n"
        } else if upper.starts_with("RCPT") && command.contains("<gone@") {
            "550 5.1.1 no such user\r\n"
        } else if upper.starts_with("DATA") {
            say(&mut stream, "354 go on\r\n").await;
            transcript.data.push(message(&mut stream).await);
            "250 2.0.0 queued\r\n"
        } else if upper.starts_with("QUIT") {
            say(&mut stream, "221 bye\r\n").await;
            return;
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

fn address(text: &str) -> Address {
    Address::parse(text).expect("address")
}

#[tokio::test]
async fn each_recipient_gets_its_outcome_and_dots_are_doubled() {
    let relay = relay(Script::default(), "localhost").await;
    let mut connection = RelayConnection::open(&relay.settings).await.expect("open");
    let sender = address("mail@rsalehin24.me");
    let recipients = [
        address("ok@example.com"),
        address("temp@example.com"),
        address("gone@example.com"),
    ];
    let message = b"Subject: dots\r\n\r\n.leading dot\r\n..two\r\nlast line without end";
    let envelope = Envelope {
        sender: Some(&sender),
        recipients: &recipients,
        message,
    };
    let outcomes = connection.send(envelope).await.expect("send");
    assert_eq!(
        outcomes,
        [
            Outcome::Sent,
            Outcome::Retry("451 4.3.0 try later".to_owned()),
            Outcome::Refused("550 5.1.1 no such user".to_owned()),
        ]
    );
    // A second message on the same connection, from the null sender.
    let bounce = Envelope {
        sender: None,
        recipients: &recipients[..1],
        message: b"Subject: second\r\n\r\nbody\r\n",
    };
    assert_eq!(
        connection.send(bounce).await.expect("send"),
        [Outcome::Sent]
    );
    connection.close().await;

    let transcript = relay.done.await.expect("relay");
    assert_eq!(
        transcript.data[0],
        b"Subject: dots\r\n\r\n..leading dot\r\n...two\r\nlast line without end\r\n"
    );
    assert_eq!(transcript.data[1], b"Subject: second\r\n\r\nbody\r\n");
    let commands = transcript.commands;
    assert_eq!(commands[0], "EHLO mail.rsalehin24.me");
    assert_eq!(commands[1], "STARTTLS");
    assert_eq!(
        commands[3],
        "AUTH PLAIN AHJlbGF5LXVzZXJAZXhhbXBsZS5jb20AcmVsYXkta2V5"
    );
    assert!(commands.contains(&"MAIL FROM:<mail@rsalehin24.me>".to_owned()));
    assert!(commands.contains(&"MAIL FROM:<>".to_owned()));
    assert_eq!(commands.last().map(String::as_str), Some("QUIT"));
}

#[tokio::test]
async fn when_every_recipient_is_refused_no_data_is_sent() {
    let relay = relay(Script::default(), "localhost").await;
    let mut connection = RelayConnection::open(&relay.settings).await.expect("open");
    let recipients = [address("gone@example.com")];
    let envelope = Envelope {
        sender: None,
        recipients: &recipients,
        message: b"Subject: x\r\n\r\nbody\r\n",
    };
    let outcomes = connection.send(envelope).await.expect("send");
    assert!(matches!(outcomes[..], [Outcome::Refused(_)]));
    connection.close().await;
    let transcript = relay.done.await.expect("relay");
    assert!(transcript.data.is_empty());
    assert!(transcript.commands.contains(&"RSET".to_owned()));
}

#[tokio::test]
async fn without_starttls_nothing_is_sent_in_the_clear() {
    let script = Script {
        no_starttls: true,
        ..Script::default()
    };
    let relay = relay(script, "localhost").await;
    let opened = RelayConnection::open(&relay.settings).await;
    assert!(matches!(opened, Err(RelayError::NoStartTls)), "{opened:?}");
    drop(opened);
    let transcript = relay.done.await.expect("relay");
    assert!(
        transcript
            .commands
            .iter()
            .all(|command| !command.starts_with("AUTH"))
    );
}

#[tokio::test]
async fn a_certificate_for_another_name_is_refused() {
    let relay = relay(Script::default(), "relay.example.net").await;
    let opened = RelayConnection::open(&relay.settings).await;
    assert!(matches!(opened, Err(RelayError::Tls(_))), "{opened:?}");
}

#[tokio::test]
async fn bytes_sent_before_the_handshake_end_the_connection() {
    let script = Script {
        inject_after_starttls: true,
        ..Script::default()
    };
    let relay = relay(script, "localhost").await;
    let opened = RelayConnection::open(&relay.settings).await;
    assert!(matches!(opened, Err(RelayError::Injected)), "{opened:?}");
}

#[tokio::test]
async fn a_silent_relay_times_out() {
    let script = Script {
        silent: true,
        ..Script::default()
    };
    let relay = relay(script, "localhost").await;
    let opened = RelayConnection::open(&relay.settings).await;
    assert!(matches!(opened, Err(RelayError::Timeout)), "{opened:?}");
}

#[tokio::test]
async fn a_closed_port_is_a_connection_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    drop(listener);
    let mut settings = relay(Script::default(), "localhost").await.settings;
    settings.port = port;
    let opened = RelayConnection::open(&settings).await;
    assert!(matches!(opened, Err(RelayError::Io(_))), "{opened:?}");
}
