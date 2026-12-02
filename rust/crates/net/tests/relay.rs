//! The relay client against a scripted relay on loopback: STARTTLS, verified TLS, AUTH, the
//! outcome of each recipient, dot-stuffing, and the ways a connection fails.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod relay_support;

use mailadmin_core::Address;
use mailadmin_net::{Envelope, Outcome, RelayConnection, RelayError};
use relay_support::{Script, relay};
use tokio::net::TcpListener;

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

#[tokio::test]
async fn a_refused_data_resets_the_envelope_for_the_next_message() {
    let script = Script {
        refuse_data: true,
        ..Script::default()
    };
    let relay = relay(script, "localhost").await;
    let mut connection = RelayConnection::open(&relay.settings).await.expect("open");
    let recipients = [address("ok@example.com")];
    let envelope = Envelope {
        sender: None,
        recipients: &recipients,
        message: b"Subject: x\r\n\r\nbody\r\n",
    };
    let outcomes = connection.send(envelope).await.expect("send");
    assert!(matches!(&outcomes[..], [Outcome::Refused(text)] if text.starts_with("554")));
    connection.close().await;
    let commands = relay.done.await.expect("relay").commands;
    let data = commands
        .iter()
        .position(|command| command == "DATA")
        .expect("DATA");
    assert_eq!(commands.get(data + 1).map(String::as_str), Some("RSET"));
}

#[tokio::test]
async fn a_reply_before_the_message_is_sent_ends_the_connection() {
    let script = Script {
        early_reply: true,
        ..Script::default()
    };
    let relay = relay(script, "localhost").await;
    let mut connection = RelayConnection::open(&relay.settings).await.expect("open");
    let recipients = [address("ok@example.com")];
    let envelope = Envelope {
        sender: None,
        recipients: &recipients,
        message: b"Subject: x\r\n\r\nbody\r\n",
    };
    let sent = connection.send(envelope).await;
    assert!(matches!(sent, Err(RelayError::Malformed)), "{sent:?}");
}

#[tokio::test]
async fn only_235_signs_in_and_a_reply_must_keep_one_code() {
    for script in [
        Script {
            auth_challenge: true,
            ..Script::default()
        },
        Script {
            mixed_codes: true,
            ..Script::default()
        },
    ] {
        let relay = relay(script, "localhost").await;
        let opened = RelayConnection::open(&relay.settings).await;
        assert!(
            matches!(opened, Err(RelayError::Refused(_) | RelayError::Malformed)),
            "{opened:?}"
        );
    }
}
