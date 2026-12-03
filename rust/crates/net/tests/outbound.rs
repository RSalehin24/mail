//! The queue worker over a real store and a scripted relay: what is sent leaves the queue,
//! what may still go waits, and what cannot go is bounced to a local sender only.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod relay_support;

use std::sync::{Arc, Mutex};

use mailadmin_core::Address;
use mailadmin_net::{Changes, QueueWorker, RelaySettings, RelaySource, Sending};
use mailadmin_queue::LIFETIME;
use mailadmin_store::{Event, NewOutbound, Store};
use relay_support::{Script, relay};
use tempfile::TempDir;
use tokio::net::TcpListener;

const NOW: i64 = 1_764_547_200;
const MESSAGE: &[u8] = b"From: mail@rsalehin24.me\r\nSubject: out\r\n\r\nbody\r\n";

fn address(text: &str) -> Address {
    Address::parse(text).expect("address")
}

struct Queue {
    directory: TempDir,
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
            directory,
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
            relay: Arc::new(relay),
            hostname: "mail.rsalehin24.me".to_owned(),
            changes: Changes::new(),
        })
    }

    /// Relay refusals counted for the monitors.
    fn refusals(&self) -> i64 {
        let store = self.store.lock().unwrap();
        store.events_since(Event::RelayRefusal, 0).expect("events")
    }

    /// Everything due by `now`, as (recipient, attempts).
    fn waiting(&self, now: i64) -> Vec<(String, u32)> {
        let mut store = self.store.lock().unwrap();
        let rows = store.due_outbound(now, 100).expect("due").rows;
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
    // One refused recipient is not a refusal of our login or sender.
    assert_eq!(queue.refusals(), 0);
}

#[tokio::test]
async fn only_a_refused_sender_is_counted_for_the_monitors() {
    let queue = Queue::new();
    // A refused recipient and a refused message body are ordinary bounces.
    queue.enqueue(Some("mail@rsalehin24.me"), &["gone@example.com"], NOW);
    let bounced = relay(Script::default(), "localhost").await;
    queue
        .worker(bounced.settings)
        .round(NOW)
        .await
        .expect("round");
    let script = Script {
        refuse_data: true,
        ..Script::default()
    };
    queue.enqueue(Some("mail@rsalehin24.me"), &["ok@example.com"], NOW);
    let refused_data = relay(script, "localhost").await;
    queue
        .worker(refused_data.settings)
        .round(NOW)
        .await
        .expect("round");
    assert_eq!(queue.refusals(), 0);

    queue.enqueue(Some("refused@rsalehin24.me"), &["ok@example.com"], NOW);
    let refused_sender = relay(Script::default(), "localhost").await;
    queue
        .worker(refused_sender.settings)
        .round(NOW)
        .await
        .expect("round");
    assert_eq!(queue.refusals(), 1);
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

/// Settings for a relay nobody listens at.
async fn no_relay() -> RelaySettings {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    drop(listener);
    let mut settings = relay(Script::default(), "localhost").await.settings;
    settings.port = port;
    settings
}

#[tokio::test]
async fn a_bounce_that_cannot_be_stored_waits_and_is_never_sent_again() {
    use std::os::unix::fs::PermissionsExt;
    let queue = Queue::new();
    queue.enqueue(Some("mail@rsalehin24.me"), &["gone@example.com"], NOW);
    let staging = queue.directory.path().join("mail/tmp");
    std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o500)).expect("chmod");
    let relay = relay(Script::default(), "localhost").await;
    queue
        .worker(relay.settings)
        .round(NOW)
        .await
        .expect("round");
    assert!(queue.inbox().is_empty());
    assert!(queue.waiting(NOW + 60).is_empty(), "waits an hour");

    // An hour later the disk has room; the bounce is stored without the relay.
    std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    let later = NOW + 3600;
    queue
        .worker(no_relay().await)
        .round(later)
        .await
        .expect("round");
    assert!(queue.waiting(later + LIFETIME).is_empty());
    let inbox = queue.inbox();
    assert_eq!(inbox.len(), 1);
    assert!(inbox[0].contains("gone@example.com"), "{}", inbox[0]);
}

/// No relay saved yet (D-195): the dashboard has not been given a login.
#[derive(Debug)]
struct Unsaved;

impl RelaySource for Unsaved {
    fn current(&self) -> Option<RelaySettings> {
        None
    }
}

#[tokio::test]
async fn with_no_relay_saved_nothing_is_tried_or_counted() {
    let queue = Queue::new();
    queue.enqueue(Some("mail@rsalehin24.me"), &["a@example.com"], NOW);
    let worker = QueueWorker::new(Sending {
        store: Arc::clone(&queue.store),
        relay: Arc::new(Unsaved),
        hostname: "mail.rsalehin24.me".to_owned(),
        changes: Changes::new(),
    });
    assert_eq!(worker.round(NOW).await.expect("round"), 0);
    assert_eq!(queue.waiting(NOW), [("a@example.com".to_owned(), 0)]);
}
