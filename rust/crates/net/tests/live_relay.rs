//! One real message through the real relay (PLAN-TREE 6.6, D-179). Ignored by default: it
//! sends mail. Run only with the owner's approval:
//!
//! ```text
//! MAILADMIN_LIVE_RELAY_HOST=smtp-relay.brevo.com MAILADMIN_LIVE_RELAY_USER=... \
//! MAILADMIN_LIVE_RELAY_KEY=... MAILADMIN_LIVE_TO=... \
//! cargo test -p mailadmin-net --test live_relay -- --ignored --nocapture
//! ```
//!
//! The message is queued in a throwaway store and sent by one round of the queue worker with
//! the public web roots, exactly as `serve` does. Nothing is printed of the login.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use mailadmin_core::{Address, Secret};
use mailadmin_net::{Changes, QueueWorker, RelaySettings, RelayTimeouts, Sending, trusted_roots};
use mailadmin_smtp::{Completion, completed};
use mailadmin_store::{NewOutbound, Store};

const SENDER: &str = "mail@rsalehin24.me";
const HOSTNAME: &str = "mail.rsalehin24.me";

fn variable(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

#[tokio::test]
#[ignore = "sends a real message through the relay; needs the owner's approval and a login"]
async fn one_message_goes_out_through_the_relay() {
    let now = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap();
    let to = Address::parse(&variable("MAILADMIN_LIVE_TO")).expect("recipient");
    let directory = tempfile::tempdir().expect("directory");
    let mut store = Store::open(directory.path()).expect("store");
    store
        .ensure_primary_domain("rsalehin24.me", now)
        .expect("domain");
    let sender = Address::parse(SENDER).expect("sender");
    store.create_account(&sender, now).expect("account");
    let body = format!(
        "From: Mail Admin test <{SENDER}>\r\nTo: <{}>\r\nSubject: mailadmin relay test (6.6)\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/plain; charset=us-ascii\r\n\r\n\
         One test message from the new Rust mail server, sent through the relay.\r\n",
        to.as_str()
    );
    let unique = format!("{now:x}.relaytest");
    let completion = Completion {
        hostname: HOSTNAME,
        now,
        unique: &unique,
    };
    let message = completed(body.as_bytes(), completion);
    let queued = NewOutbound {
        bytes: &message,
        sender: Some(&sender),
        recipients: std::slice::from_ref(&to),
    };
    store.enqueue(queued, now).expect("enqueue");
    let store = Arc::new(Mutex::new(store));
    let relay = RelaySettings {
        host: variable("MAILADMIN_LIVE_RELAY_HOST"),
        port: 587,
        hello: HOSTNAME.to_owned(),
        username: variable("MAILADMIN_LIVE_RELAY_USER"),
        password: Secret::new(variable("MAILADMIN_LIVE_RELAY_KEY")),
        tls: trusted_roots().expect("roots"),
        timeouts: RelayTimeouts::default(),
    };
    let worker = QueueWorker::new(Sending {
        store: Arc::clone(&store),
        relay: Arc::new(relay),
        hostname: HOSTNAME.to_owned(),
        changes: Changes::new(),
    });
    assert_eq!(worker.round(now).await.expect("round"), 1);
    let mut store = store.lock().unwrap();
    let left = store.due_outbound(i64::MAX - 1, 10).expect("due").rows;
    assert!(
        left.is_empty(),
        "not sent: {:?}",
        left.first().map(|row| &row.last_error)
    );
    // A refusal would also empty the queue, but leave a bounce in the sender's INBOX.
    let account = store.find_account(&sender).expect("find").expect("account");
    let inbox = store
        .folder_id(account, "INBOX")
        .expect("folder")
        .expect("inbox");
    assert!(
        store.messages(inbox).expect("list").is_empty(),
        "the relay refused: see the bounce"
    );
    println!("sent: the relay accepted the message (Message-ID <{unique}@{HOSTNAME}>)");
}
