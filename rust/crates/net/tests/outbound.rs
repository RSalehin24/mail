//! The queue worker over a real store and a scripted relay: what is sent leaves the queue,
//! what may still go waits, and what cannot go is bounced to a local sender only.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod relay_support;

use std::sync::{Arc, Mutex};

use mailadmin_core::Address;
use mailadmin_net::{Changes, QueueWorker, RelaySettings, Sending};
use mailadmin_queue::LIFETIME;
use mailadmin_store::{NewOutbound, Store};
use relay_support::{Script, relay};
use tempfile::TempDir;
use tokio::net::TcpListener;

const NOW: i64 = 1_764_547_200;
const MESSAGE: &[u8] = b"From: mail@rsalehin24.me\r\nSubject: out\r\n\r\nbody\r\n";

fn address(text: &str) -> Address {
    Address::parse(text).expect("address")
}

struct Queue {
    _directory: TempDir,
    store: Arc<Mutex<Store>>,
}

impl Queue {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("directory");
        let mut store = Store::open(directory.path()).expect("open");
        store
            .ensure_primary_domain("rsalehin24.me", NOW)
            .expect("domain");
        store
            .create_account(&address("mail@rsalehin24.me"), NOW)
            .expect("account");
        Self {
            _directory: directory,
            store: Arc::new(Mutex::new(store)),
        }
    }

    fn enqueue(&self, sender: Option<&str>, recipients: &[&str], when: i64) {
        let sender = sender.map(address);
        let recipients: Vec<Address> = recipients.iter().map(|text| address(text)).collect();
        let message = NewOutbound {
            bytes: MESSAGE,
            sender: sender.as_ref(),
            recipients: &recipients,
        };
        self.store
            .lock()
            .unwrap()
            .enqueue(message, when)
            .expect("enqueue");
    }

    fn worker(&self, relay: RelaySettings) -> QueueWorker {
        QueueWorker::new(Sending {
            store: Arc::clone(&self.store),
            relay,
            hostname: "mail.rsalehin24.me".to_owned(),
            changes: Changes::new(),
        })
    }

    /// Everything due by `now`, as (recipient, attempts).
    fn waiting(&self, now: i64) -> Vec<(String, u32)> {
        let store = self.store.lock().unwrap();
        let rows = store.due_outbound(now, 100).expect("due");
        rows.into_iter()
            .map(|row| (row.recipient.as_str().to_owned(), row.attempts))
            .collect()
    }

    /// The messages in the sender's INBOX.
    fn inbox(&self) -> Vec<String> {
        let store = self.store.lock().unwrap();
        let account = store
            .find_account(&address("mail@rsalehin24.me"))
            .unwrap()
            .unwrap();
        let inbox = store.folder_id(account, "INBOX").unwrap().unwrap();
        store
            .messages(inbox)
            .unwrap()
            .iter()
            .map(|message| {
                String::from_utf8_lossy(&store.read(inbox, message.uid).unwrap()).into_owned()
            })
            .collect()
    }
}

#[tokio::test]
async fn sent_recipients_leave_and_a_refused_one_is_bounced_to_the_sender() {
    let queue = Queue::new();
    queue.enqueue(
        Some("mail@rsalehin24.me"),
        &["ok@example.com", "gone@example.com", "temp@example.com"],
        NOW,
    );
    let relay = relay(Script::default(), "localhost").await;
    let handled = queue
        .worker(relay.settings)
        .round(NOW)
        .await
        .expect("round");
    assert_eq!(handled, 3);

    // The temporary failure waits a minute; nothing else is left.
    assert!(queue.waiting(NOW).is_empty());
    assert_eq!(
        queue.waiting(NOW + 60),
        vec![("temp@example.com".to_owned(), 1)]
    );
    let inbox = queue.inbox();
    assert_eq!(inbox.len(), 1);
    assert!(
        inbox[0].contains("Final-Recipient: rfc822; gone@example.com"),
        "{}",
        inbox[0]
    );
    assert!(
        !inbox[0].contains("Final-Recipient: rfc822; temp@"),
        "{}",
        inbox[0]
    );
    assert!(inbox[0].contains("Subject: out"), "{}", inbox[0]);
    let transcript = relay.done.await.expect("relay");
    assert_eq!(transcript.data.len(), 1);
}

#[tokio::test]
async fn a_temporary_failure_past_the_lifetime_is_bounced() {
    let queue = Queue::new();
    queue.enqueue(Some("mail@rsalehin24.me"), &["temp@example.com"], NOW);
    let relay = relay(Script::default(), "localhost").await;
    let late = NOW + LIFETIME;
    queue
        .worker(relay.settings)
        .round(late)
        .await
        .expect("round");
    assert!(queue.waiting(late + LIFETIME).is_empty());
    let inbox = queue.inbox();
    assert_eq!(inbox.len(), 1);
    assert!(inbox[0].contains("Status: 4.3.0"), "{}", inbox[0]);
}

#[tokio::test]
async fn without_a_relay_everything_waits_and_no_one_is_bounced() {
    let queue = Queue::new();
    queue.enqueue(
        Some("mail@rsalehin24.me"),
        &["a@example.com", "b@example.com"],
        NOW,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    drop(listener);
    let mut settings = relay(Script::default(), "localhost").await.settings;
    settings.port = port;
    queue.worker(settings).round(NOW).await.expect("round");
    assert_eq!(
        queue.waiting(NOW + 60),
        vec![
            ("a@example.com".to_owned(), 1),
            ("b@example.com".to_owned(), 1)
        ]
    );
    assert!(queue.inbox().is_empty());
}

#[tokio::test]
async fn no_bounce_goes_to_the_null_sender_or_to_a_sender_elsewhere() {
    let queue = Queue::new();
    queue.enqueue(None, &["gone@example.com"], NOW);
    queue.enqueue(Some("someone@example.org"), &["gone@example.net"], NOW);
    let relay = relay(Script::default(), "localhost").await;
    queue
        .worker(relay.settings)
        .round(NOW)
        .await
        .expect("round");
    assert!(queue.waiting(NOW + LIFETIME).is_empty());
    assert!(queue.inbox().is_empty());
}

#[tokio::test]
async fn nothing_due_means_no_connection() {
    let queue = Queue::new();
    queue.enqueue(Some("mail@rsalehin24.me"), &["a@example.com"], NOW + 600);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    drop(listener);
    let mut settings = relay(Script::default(), "localhost").await.settings;
    settings.port = port;
    let handled = queue.worker(settings).round(NOW).await.expect("round");
    assert_eq!(handled, 0);
    assert_eq!(
        queue.waiting(NOW + 600),
        vec![("a@example.com".to_owned(), 0)]
    );
}
