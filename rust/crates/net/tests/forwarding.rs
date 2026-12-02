//! Forwarding to outside addresses on port 25 (6.5, D-175): the copy goes to the queue in the
//! name of the forwarding address, the author moves to Reply-To, loops end at the third hop.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

#[allow(dead_code, reason = "each test file uses part of the support code")]
mod support;

use mailadmin_core::Address;
use mailadmin_store::{Forwarding, Outbound};
use support::{Client, Server};

fn address(text: &str) -> Address {
    Address::parse(text).expect("address")
}

fn forward(server: &Server, from: &str, to: &str, keep_local: bool) {
    let rule = Forwarding {
        address: address(from),
        destination: address(to),
        keep_local,
    };
    server.store().set_forwarding(&rule, 1).expect("rule");
}

fn queued(server: &Server) -> Vec<(Outbound, String)> {
    let mut store = server.store();
    let rows = store.due_outbound(i64::MAX - 1, 100).expect("due").rows;
    rows.into_iter()
        .map(|row| {
            let bytes = store.outbound_message(&row.file).expect("file");
            (row, String::from_utf8_lossy(&bytes).into_owned())
        })
        .collect()
}

const MESSAGE: &str = "From: Alice <alice@sender.example>\r\nSubject: hello\r\n\r\nbody\r\n";

#[tokio::test]
async fn mail_for_a_forwarding_address_is_queued_in_its_name() {
    let server = Server::start().await;
    let mut client = Client::connect(server.address).await;
    forward(&server, "shop@rsalehin24.me", "owner@gmail.com", false);
    let reply = client
        .send_message(
            "alice@sender.example",
            &["shop+news@rsalehin24.me"],
            MESSAGE,
        )
        .await;
    assert!(reply.starts_with("250"), "{reply}");
    let queued = queued(&server);
    assert_eq!(queued.len(), 1);
    let (row, text) = &queued[0];
    assert_eq!(row.recipient.as_str(), "owner@gmail.com");
    assert_eq!(
        row.sender.as_ref().map(Address::as_str),
        Some("shop@rsalehin24.me")
    );
    assert!(
        text.starts_with("X-Forwarded-By: shop@rsalehin24.me\r\n"),
        "{text}"
    );
    assert!(
        text.contains("From: \"Alice via rsalehin24.me\" <shop@rsalehin24.me>"),
        "{text}"
    );
    assert!(
        text.contains("Reply-To: Alice <alice@sender.example>"),
        "{text}"
    );
    assert!(
        text.contains("Received: "),
        "the trace header goes along: {text}"
    );
}

#[tokio::test]
async fn keep_local_leaves_a_copy_and_junk_is_never_forwarded() {
    let server = Server::start().await;
    let mut client = Client::connect(server.address).await;
    forward(&server, "mail@rsalehin24.me", "owner@gmail.com", true);
    let reply = client
        .send_message("alice@sender.example", &["mail@rsalehin24.me"], MESSAGE)
        .await;
    assert!(reply.starts_with("250"), "{reply}");
    assert_eq!(queued(&server).len(), 1);
    assert_eq!(server.inbox("mail@rsalehin24.me").len(), 1);

    let reply = client
        .send_message("bad@spam.example", &["mail@rsalehin24.me"], MESSAGE)
        .await;
    assert!(reply.starts_with("250"), "{reply}");
    assert_eq!(queued(&server).len(), 1, "junk is not forwarded");
    assert_eq!(server.junk("mail@rsalehin24.me").len(), 1);
}

#[tokio::test]
async fn the_third_hop_is_refused_as_a_loop() {
    let server = Server::start().await;
    let mut client = Client::connect(server.address).await;
    forward(&server, "shop@rsalehin24.me", "owner@gmail.com", false);
    let looped = format!(
        "X-Forwarded-By: a@x.example\r\nX-Forwarded-By: b@y.example\r\n\
         X-Forwarded-By: c@z.example\r\n{MESSAGE}"
    );
    let reply = client
        .send_message("alice@sender.example", &["shop@rsalehin24.me"], &looped)
        .await;
    assert!(reply.starts_with("554"), "{reply}");
    assert!(queued(&server).is_empty());
}

#[tokio::test]
async fn an_address_without_mailbox_or_rule_is_still_refused() {
    let server = Server::start().await;
    let mut client = Client::connect(server.address).await;
    let reply = client
        .send_message("alice@sender.example", &["shop@rsalehin24.me"], MESSAGE)
        .await;
    assert!(reply.starts_with("550"), "{reply}");
}

#[tokio::test]
async fn a_loop_skips_only_the_forward_and_local_copies_are_kept() {
    let server = Server::start().await;
    let mut client = Client::connect(server.address).await;
    forward(&server, "other@rsalehin24.me", "owner@gmail.com", true);
    let looped = format!(
        "X-Forwarded-By: a@x.example\r\nX-Forwarded-By: b@y.example\r\n\
         X-Forwarded-By: c@z.example\r\n{MESSAGE}"
    );
    let reply = client
        .send_message(
            "alice@sender.example",
            &["mail@rsalehin24.me", "other@rsalehin24.me"],
            &looped,
        )
        .await;
    assert!(reply.starts_with("250"), "{reply}");
    assert!(queued(&server).is_empty());
    assert_eq!(server.inbox("mail@rsalehin24.me").len(), 1);
    assert_eq!(server.inbox("other@rsalehin24.me").len(), 1);
}

#[tokio::test]
async fn a_bounce_is_never_forwarded() {
    let server = Server::start().await;
    let mut client = Client::connect(server.address).await;
    forward(&server, "shop@rsalehin24.me", "owner@gmail.com", false);
    let reply = client
        .send_message("", &["shop@rsalehin24.me"], MESSAGE)
        .await;
    assert!(reply.starts_with("250"), "{reply}");
    assert!(queued(&server).is_empty());
}
