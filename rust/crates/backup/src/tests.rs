//! A backup of a real store into a bucket in memory, and its restore.

#![allow(clippy::expect_used)]

use std::sync::{Arc, Mutex};

use mailadmin_core::{Address, Secret};
use mailadmin_store::{Flags, NewMessage, Store};

use crate::engine::{DATA, SNAPSHOTS};
use crate::objects::MemoryObjects;
use crate::{BackupError, Engine};

const NOW: i64 = 1_796_342_400;
const DAY: i64 = 86_400;

struct Fixture {
    directory: tempfile::TempDir,
    store: Arc<Mutex<Store>>,
    objects: Arc<MemoryObjects>,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("directory");
        let mut store = Store::open(directory.path()).expect("store");
        store
            .ensure_primary_domain("rsalehin24.me", NOW)
            .expect("domain");
        let address = Address::parse("mail@rsalehin24.me").expect("address");
        let account = store.create_account(&address, NOW).expect("account");
        let inbox = store
            .folder_id(account, "INBOX")
            .expect("read")
            .expect("inbox");
        let message = NewMessage {
            bytes: b"Subject: kept\r\n\r\nbody\r\n",
            internal_date: NOW,
            flags: Flags::SEEN,
        };
        store.deliver(inbox, message).expect("deliver");
        std::fs::write(directory.path().join("keys"), [7_u8; 64]).expect("keys");
        Self {
            directory,
            store: Arc::new(Mutex::new(store)),
            objects: Arc::new(MemoryObjects::default()),
        }
    }

    fn engine(&self, password: &str) -> Engine {
        Engine::new(
            Arc::clone(&self.objects) as Arc<dyn crate::Objects>,
            Secret::new(password.to_owned()),
            (self.directory.path().to_owned(), Arc::clone(&self.store)),
        )
    }

    fn keys(&self, prefix: &str) -> Vec<String> {
        let objects = self.objects.0.lock().expect("objects");
        objects
            .keys()
            .filter(|key| key.starts_with(prefix))
            .cloned()
            .collect()
    }
}

#[tokio::test]
async fn a_backup_restores_into_a_store_that_opens_with_the_same_mail() {
    let fixture = Fixture::new();
    let engine = fixture.engine("backup password");
    let first = engine.back_up(NOW).await.expect("backup");
    assert!(first.verified);
    assert_eq!((first.files, first.missing), (3, 0));
    assert!(first.uploaded_objects >= 3);
    // Nothing changed: only nothing new is uploaded the next day.
    let second = engine.back_up(NOW + DAY).await.expect("backup");
    assert!(second.verified);
    assert!(second.uploaded_objects <= 1, "{second:?}");
    assert!(!fixture.directory.path().join("backup-staging").exists());
    // The bucket never holds the message in plain form.
    let plain = fixture
        .objects
        .0
        .lock()
        .expect("objects")
        .values()
        .any(|bytes| bytes.windows(4).any(|window| window == b"kept"));
    assert!(!plain);

    let target = tempfile::tempdir().expect("target");
    let restored = engine.restore(None, target.path()).await.expect("restore");
    assert_eq!(restored.snapshot, second.snapshot);
    assert_eq!(
        std::fs::read(target.path().join("keys")).expect("keys"),
        [7_u8; 64]
    );
    let store = Store::open(target.path()).expect("open restored");
    let address = Address::parse("mail@rsalehin24.me").expect("address");
    let account = store
        .find_account(&address)
        .expect("find")
        .expect("account");
    let inbox = store
        .folder_id(account, "INBOX")
        .expect("read")
        .expect("inbox");
    let body = store.read(inbox, mailadmin_store::Uid(1)).expect("message");
    assert_eq!(body, b"Subject: kept\r\n\r\nbody\r\n");
}

#[tokio::test]
async fn a_wrong_password_or_a_changed_object_is_refused() {
    let fixture = Fixture::new();
    fixture.engine("right").back_up(NOW).await.expect("backup");
    let wrong = fixture.engine("wrong").back_up(NOW + 1).await;
    assert!(matches!(wrong, Err(BackupError::WrongPassword)));
    let key = fixture.keys(DATA).into_iter().next().expect("object");
    {
        let mut objects = fixture.objects.0.lock().expect("objects");
        if let Some(byte) = objects.get_mut(&key).and_then(|bytes| bytes.get_mut(20)) {
            *byte ^= 1;
        }
    }
    let target = tempfile::tempdir().expect("target");
    let restored = fixture.engine("right").restore(None, target.path()).await;
    assert!(restored.is_err());
    let busy = fixture.directory.path();
    assert!(fixture.engine("right").restore(None, busy).await.is_err());
}

#[tokio::test]
async fn old_snapshots_and_their_unused_objects_go() {
    let fixture = Fixture::new();
    let engine = fixture.engine("p");
    for day in 0..9 {
        engine.back_up(NOW + day * DAY).await.expect("backup");
    }
    assert_eq!(fixture.keys(SNAPSHOTS).len(), 7);
    // Every object left is used by a kept snapshot: a restore of the oldest kept works.
    let oldest = fixture.keys(SNAPSHOTS).into_iter().next().expect("oldest");
    let id = oldest.trim_start_matches(SNAPSHOTS).to_owned();
    let target = tempfile::tempdir().expect("target");
    engine
        .restore(Some(&id), target.path())
        .await
        .expect("restore oldest");
}
