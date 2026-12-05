//! Submission over a real socket: STARTTLS, a real password check, then local copies and
//! queued mail for everyone else.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

#[allow(dead_code, reason = "only the store helpers are used here")]
mod support;
mod tls_support;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailadmin_auth::PasswordHasher;
use mailadmin_core::{Address, Secret, encode_base64};
use mailadmin_net::{
    Changes, ConnectionLimits, RateLimits, SignIn, SmtpServer, SmtpSettings, Storage, Submission,
    SubmissionSettings, Timeouts, TlsSource,
};
use mailadmin_smtp::{Limits, Listener};
use mailadmin_store::Store;
use rustls::pki_types::ServerName;
use support::{inbox_messages, open_store};
use tempfile::TempDir;
use tls_support::{certificate, connector};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

const PASSWORD: &str = "correct horse";

struct Server {
    directory: TempDir,
    address: SocketAddr,
    store: Arc<Mutex<Store>>,
    connector: TlsConnector,
}

async fn start(rate: RateLimits) -> Server {
    let directory = tempfile::tempdir().expect("directory");
    let data = directory.path().join("data");
    let (submission, store) = submission(&data, rate);
    let pair = certificate(directory.path(), "mail.example.org");
    let tls = Arc::new(TlsSource::from_pem(&pair.chain, &pair.key).expect("tls"));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let server = SmtpServer::new(smtp_settings(), submission, Some(tls));
    tokio::spawn(server.serve(listener, std::future::pending()));
    Server {
        directory,
        address,
        store,
        connector: connector(&pair.chain, &rustls::version::TLS13),
    }
}

/// Submission over a new store in `data`, where `mail@rsalehin24.me` has the test password.
fn submission(data: &std::path::Path, rate: RateLimits) -> (Submission, Arc<Mutex<Store>>) {
    let mut store = open_store(data);
    let hasher = Arc::new(PasswordHasher::new());
    let hash = hasher
        .hash(&Secret::new(PASSWORD.to_owned()))
        .expect("hash");
    let me = Address::parse("mail@rsalehin24.me").expect("address");
    store.set_password_hash(&me, &hash, 1).expect("password");
    let store = Arc::new(Mutex::new(store));
    let storage = Storage {
        store: Arc::clone(&store),
        spool_directory: &data.join("spool"),
        changes: Changes::new(),
    };
    let settings = SubmissionSettings {
        hostname: "mail.rsalehin24.me".to_owned(),
        postmaster: me,
        rate,
    };
    let sign_in = SignIn::new(Arc::clone(&store), hasher);
    let submission = Submission::new(storage, sign_in, settings).expect("submission");
    (submission, store)
}

fn smtp_settings() -> SmtpSettings {
    SmtpSettings {
        hostname: "mail.rsalehin24.me".to_owned(),
        limits: Limits::default(),
        connections: ConnectionLimits::default(),
        timeouts: Timeouts {
            greeting_delay: Duration::from_millis(5),
            command: Duration::from_secs(20),
            data: Duration::from_secs(20),
            session: Duration::from_secs(60),
        },
        drain: Duration::from_millis(100),
        listener: Listener::Submission,
    }
}

type Secure = BufReader<tokio_rustls::client::TlsStream<TcpStream>>;

/// Connected, over TLS and greeted again; not signed in.
async fn secure(server: &Server) -> Secure {
    let mut plain = BufReader::new(TcpStream::connect(server.address).await.expect("connect"));
    reply(&mut plain).await;
    assert!(
        ask(&mut plain, "EHLO client\r\n")
            .await
            .contains("STARTTLS")
    );
    assert!(
        ask(&mut plain, "AUTH PLAIN AGEAYg==\r\n")
            .await
            .starts_with("538")
    );
    assert!(ask(&mut plain, "STARTTLS\r\n").await.starts_with("220"));
    let name = ServerName::try_from("mail.example.org").expect("name");
    let stream = server
        .connector
        .connect(name, plain.into_inner())
        .await
        .expect("handshake");
    let mut secure = BufReader::new(stream);
    assert!(
        ask(&mut secure, "EHLO client\r\n")
            .await
            .contains("AUTH PLAIN LOGIN")
    );
    secure
}

async fn signed_in(server: &Server) -> Secure {
    let mut client = secure(server).await;
    let token = encode_base64(format!("\0mail@rsalehin24.me\0{PASSWORD}").as_bytes());
    let line = format!(
        "AUTH PLAIN {}\r\n",
        String::from_utf8(token).expect("ascii")
    );
    assert!(ask(&mut client, &line).await.starts_with("235"));
    client
}

async fn reply<S: AsyncRead + Unpin>(stream: &mut BufReader<S>) -> String {
    let mut text = String::new();
    loop {
        let mut line = String::new();
        let read = timeout(Duration::from_secs(20), stream.read_line(&mut line))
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

async fn ask<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut BufReader<S>, line: &str) -> String {
    stream
        .get_mut()
        .write_all(line.as_bytes())
        .await
        .expect("write");
    reply(stream).await
}

/// Sends one message and returns the reply to its end.
async fn send(client: &mut Secure, recipients: &[&str], message: &str) -> String {
    assert!(
        ask(client, "MAIL FROM:<mail@rsalehin24.me>\r\n")
            .await
            .starts_with("250")
    );
    for recipient in recipients {
        let answer = ask(client, &format!("RCPT TO:<{recipient}>\r\n")).await;
        assert!(answer.starts_with("250"), "{recipient}: {answer}");
    }
    assert!(ask(client, "DATA\r\n").await.starts_with("354"));
    ask(client, &format!("{message}\r\n.\r\n")).await
}

#[tokio::test]
async fn a_message_goes_to_local_mailboxes_and_the_queue_with_date_and_id_added() {
    let server = start(RateLimits::default()).await;
    let mut client = signed_in(&server).await;
    let message = "From: Me <mail@rsalehin24.me>\r\nSubject: hello\r\n\r\nbody";
    let answer = send(
        &mut client,
        &["other@rsalehin24.me", "friend@example.com"],
        message,
    )
    .await;
    assert!(answer.starts_with("250"), "{answer}");

    let mut store = server.store.lock().expect("lock");
    let local = inbox_messages(&store, "other@rsalehin24.me");
    assert_eq!(local.len(), 1);
    let text = String::from_utf8_lossy(&local[0]).into_owned();
    assert!(text.starts_with("Date: "), "{text}");
    assert!(text.contains("Message-ID: <"), "{text}");
    assert!(
        !text.contains("Received:"),
        "the client's address is not handed on: {text}"
    );
    let queued = store.due_outbound(i64::MAX - 1, 10).expect("due").rows;
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].recipient.as_str(), "friend@example.com");
    assert_eq!(
        queued[0].sender.as_ref().map(Address::as_str),
        Some("mail@rsalehin24.me")
    );
}

#[tokio::test]
async fn wrong_passwords_other_senders_and_unknown_local_mailboxes_are_refused() {
    let server = start(RateLimits::default()).await;
    let mut client = secure(&server).await;
    let wrong = encode_base64(b"\0mail@rsalehin24.me\0wrong");
    let line = format!(
        "AUTH PLAIN {}\r\n",
        String::from_utf8(wrong).expect("ascii")
    );
    assert!(ask(&mut client, &line).await.starts_with("535"));
    assert!(
        ask(&mut client, "MAIL FROM:<mail@rsalehin24.me>\r\n")
            .await
            .starts_with("530")
    );

    let mut client = signed_in(&server).await;
    assert!(
        ask(&mut client, "MAIL FROM:<other@rsalehin24.me>\r\n")
            .await
            .starts_with("553")
    );
    assert!(
        ask(&mut client, "MAIL FROM:<mail@rsalehin24.me>\r\n")
            .await
            .starts_with("250")
    );
    assert!(
        ask(&mut client, "RCPT TO:<nobody@rsalehin24.me>\r\n")
            .await
            .starts_with("550")
    );
    assert!(ask(&mut client, "RSET\r\n").await.starts_with("250"));

    let forged = "From: other@rsalehin24.me\r\nSubject: forged\r\n\r\nbody";
    let answer = send(&mut client, &["friend@example.com"], forged).await;
    assert!(answer.starts_with("553"), "{answer}");
    let mut store = server.store.lock().expect("lock");
    assert!(
        store
            .due_outbound(i64::MAX - 1, 10)
            .expect("due")
            .rows
            .is_empty()
    );
}

#[tokio::test]
async fn the_sending_rate_counts_recipients_per_account() {
    let server = start(RateLimits {
        hourly: 2,
        daily: 5,
    })
    .await;
    let mut client = signed_in(&server).await;
    let message = "From: mail@rsalehin24.me\r\nSubject: one\r\n\r\nbody";
    assert!(
        send(&mut client, &["friend@example.com"], message)
            .await
            .starts_with("250")
    );
    let two = ["friend@example.com", "another@example.com"];
    let answer = send(&mut client, &two, message).await;
    assert!(
        answer.starts_with("450"),
        "two more would be three this hour: {answer}"
    );
    let answer = send(&mut client, &["friend@example.com"], message).await;
    assert!(answer.starts_with("250"), "one more fits: {answer}");
}

#[tokio::test]
async fn when_a_local_copy_fails_nothing_is_queued() {
    use std::os::unix::fs::PermissionsExt;
    let server = start(RateLimits::default()).await;
    let mailbox = server
        .directory
        .path()
        .join("data/mail/other@rsalehin24.me");
    std::fs::create_dir_all(&mailbox).expect("mailbox directory");
    std::fs::set_permissions(&mailbox, std::fs::Permissions::from_mode(0o500)).expect("chmod");
    let mut client = signed_in(&server).await;
    let message = "From: mail@rsalehin24.me\r\nSubject: both\r\n\r\nbody";
    let answer = send(
        &mut client,
        &["other@rsalehin24.me", "friend@example.com"],
        message,
    )
    .await;
    std::fs::set_permissions(&mailbox, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    assert!(answer.starts_with("451"), "{answer}");
    let mut store = server.store.lock().expect("lock");
    assert!(
        store
            .due_outbound(i64::MAX - 1, 10)
            .expect("due")
            .rows
            .is_empty()
    );
}

#[tokio::test]
async fn a_rule_and_its_destination_named_together_send_one_copy() {
    let server = start(RateLimits::default()).await;
    let rule = mailadmin_store::Forwarding {
        address: Address::parse("shop@rsalehin24.me").expect("address"),
        destination: Address::parse("owner@gmail.com").expect("address"),
        keep_local: false,
    };
    server
        .store
        .lock()
        .expect("lock")
        .set_forwarding(&rule, 1)
        .expect("rule");
    let mut client = signed_in(&server).await;
    let message = "From: mail@rsalehin24.me\r\nSubject: both\r\n\r\nbody";
    let answer = send(
        &mut client,
        &["shop@rsalehin24.me", "owner@gmail.com"],
        message,
    )
    .await;
    assert!(answer.starts_with("250"), "{answer}");
    let mut store = server.store.lock().expect("lock");
    assert_eq!(
        store
            .due_outbound(i64::MAX - 1, 10)
            .expect("due")
            .rows
            .len(),
        1
    );
}

#[test]
fn the_webmail_submits_through_the_same_checks_as_port_587() {
    let directory = tempfile::tempdir().expect("directory");
    let (submission, store) = submission(&directory.path().join("data"), RateLimits::default());
    let me = Address::parse("mail@rsalehin24.me").expect("address");
    let message =
        b"From: mail@rsalehin24.me\r\nTo: friend@example.com\r\nSubject: hi\r\n\r\nhello\r\n";
    let recipients = [
        "friend@example.com".to_owned(),
        "mail@rsalehin24.me".to_owned(),
    ];

    submission
        .submit(&me, &recipients, message)
        .expect("submitted");
    let mut store = store.lock().expect("store");
    let queued = store.due_outbound(i64::MAX - 1, 10).expect("due").rows;
    assert_eq!(queued.len(), 1);
    let local = inbox_messages(&store, "mail@rsalehin24.me").concat();
    let text = String::from_utf8(local).expect("text");
    assert!(
        text.contains("Message-ID: <") && text.contains("Date: "),
        "completed as on port 587: {text}"
    );
    drop(store);

    let forged = b"From: other@example.com\r\n\r\nhello\r\n";
    let refused = submission
        .submit(&me, &recipients, forged)
        .expect_err("forged");
    assert_eq!(refused.code(), 553);
    let unknown = ["nobody@rsalehin24.me".to_owned()];
    let refused = submission
        .submit(&me, &unknown, message)
        .expect_err("unknown");
    assert_eq!(refused.code(), 550);
    for bare in [
        &b"From: mail@rsalehin24.me\r\n\r\na\r.\r\n"[..],
        b"From: mail@rsalehin24.me\r\n\r\na\n",
    ] {
        let refused = submission.submit(&me, &recipients, bare).expect_err("bare");
        assert_eq!(refused.code(), 554);
    }
    let refused = submission.submit(&me, &[], message).expect_err("none");
    assert_eq!(refused.code(), 452);
    let many: Vec<String> = (0..51).map(|n| format!("r{n}@example.com")).collect();
    let refused = submission.submit(&me, &many, message).expect_err("many");
    assert_eq!(refused.code(), 452);
}
