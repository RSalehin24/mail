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
            self.directory.path().to_owned(),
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
    let restored = engine
        .restore(Some(&second.snapshot), target.path())
        .await
        .expect("restore");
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

#[tokio::test]
async fn a_lost_config_is_never_replaced_and_restore_writes_nothing() {
    let fixture = Fixture::new();
    let engine = fixture.engine("p");
    engine.back_up(NOW).await.expect("backup");
    fixture.objects.0.lock().expect("objects").remove("config");
    let target = tempfile::tempdir().expect("target");
    assert!(engine.restore(None, target.path()).await.is_err());
    assert!(engine.back_up(NOW + DAY).await.is_err());
    assert!(fixture.keys("config").is_empty());
}

#[tokio::test]
async fn retention_runs_first_so_leftovers_do_not_count_against_the_cap() {
    let fixture = Fixture::new();
    let engine = fixture.engine("p");
    engine.back_up(NOW).await.expect("backup");
    fixture
        .objects
        .0
        .lock()
        .expect("objects")
        .insert(format!("{DATA}orphan"), vec![0; 16]);
    let report = engine.back_up(NOW + DAY).await.expect("backup");
    assert!(report.removed_objects >= 1);
    assert!(!fixture.keys(DATA).contains(&format!("{DATA}orphan")));
}

#[tokio::test]
async fn future_or_foreign_snapshot_keys_are_not_taken_as_the_newest() {
    let fixture = Fixture::new();
    let engine = fixture.engine("p");
    engine.back_up(NOW + 400 * DAY).await.expect("future run");
    fixture
        .objects
        .0
        .lock()
        .expect("objects")
        .insert(format!("{SNAPSHOTS}zz"), b"stray".to_vec());
    let today = engine.back_up(NOW).await.expect("backup");
    assert!(today.verified);
    assert_eq!(
        engine.latest(NOW).await.expect("latest"),
        Some(today.snapshot.clone())
    );
    let left = fixture.keys(SNAPSHOTS);
    assert!(left.contains(&format!("{SNAPSHOTS}zz")));
    assert!(
        !left
            .iter()
            .any(|key| key.ends_with(&(NOW + 400 * DAY).to_string()))
    );
}

#[tokio::test]
async fn runs_at_the_same_time_wait_for_each_other() {
    let fixture = Fixture::new();
    let engine = fixture.engine("p");
    let (first, second) = tokio::join!(engine.back_up(NOW), engine.back_up(NOW + 60));
    assert!(first.expect("first").verified);
    assert!(second.expect("second").verified);
}

#[tokio::test]
async fn a_failed_restore_leaves_the_target_empty_for_a_retry() {
    let fixture = Fixture::new();
    let engine = fixture.engine("p");
    engine.back_up(NOW).await.expect("backup");
    let removed = fixture.keys(DATA).into_iter().last().expect("object");
    let kept = fixture
        .objects
        .0
        .lock()
        .expect("objects")
        .remove(&removed)
        .expect("bytes");
    let target = tempfile::tempdir().expect("target");
    assert!(engine.restore(None, target.path()).await.is_err());
    assert_eq!(std::fs::read_dir(target.path()).expect("list").count(), 0);
    fixture
        .objects
        .0
        .lock()
        .expect("objects")
        .insert(removed, kept);
    engine.restore(None, target.path()).await.expect("retry");
}

#[tokio::test]
async fn a_run_without_the_key_file_fails() {
    let fixture = Fixture::new();
    std::fs::remove_file(fixture.directory.path().join("keys")).expect("remove");
    assert!(fixture.engine("p").back_up(NOW).await.is_err());
}

/// The checked-in bucket written by format version 1 (`docs/plan/BACKUP-FORMAT.md`), also read
/// by `tools/backup_reader.py`. Regenerate with
/// `WRITE_BACKUP_FIXTURE=1 cargo test -p mailadmin-backup checked_in` from `rust/`.
const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/bucket-v1");
const FIXTURE_PASSWORD: &str = "fixture password for tests only";

#[tokio::test]
async fn the_checked_in_version_1_bucket_still_restores() {
    if std::env::var_os("WRITE_BACKUP_FIXTURE").is_some() {
        let fixture = Fixture::new();
        fixture
            .engine(FIXTURE_PASSWORD)
            .back_up(NOW)
            .await
            .expect("backup");
        let _ = std::fs::remove_dir_all(FIXTURE);
        for (key, bytes) in fixture.objects.0.lock().expect("objects").iter() {
            let path = std::path::Path::new(FIXTURE).join(key);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
            std::fs::write(path, bytes).expect("write");
        }
    }
    let objects = MemoryObjects::default();
    for prefix in ["config", "data", "snapshots"] {
        let root = std::path::Path::new(FIXTURE).join(prefix);
        let entries: Vec<std::path::PathBuf> = if root.is_dir() {
            std::fs::read_dir(&root)
                .expect("list")
                .map(|entry| entry.expect("entry").path())
                .collect()
        } else {
            vec![root]
        };
        for path in entries {
            let key = path
                .strip_prefix(FIXTURE)
                .expect("inside")
                .to_string_lossy()
                .into_owned();
            let bytes = std::fs::read(&path).expect("read");
            objects.0.lock().expect("objects").insert(key, bytes);
        }
    }
    let engine = Engine::for_restore(
        Arc::new(objects) as Arc<dyn crate::Objects>,
        Secret::new(FIXTURE_PASSWORD.to_owned()),
    );
    let target = tempfile::tempdir().expect("target");
    let snapshot = format!("{NOW:012}");
    engine
        .restore(Some(&snapshot), target.path())
        .await
        .expect("restore");
    let store = Store::open(target.path()).expect("open");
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
async fn a_backup_runs_while_the_server_holds_the_store() {
    let fixture = Fixture::new();
    let engine = fixture.engine("backup password");
    // Before, the copy took the server's store lock for its whole length, stalling mail.
    // The lock is held by another thread, as a busy server would.
    let (locked, release) = (std::sync::mpsc::channel(), std::sync::mpsc::channel::<()>());
    let store = Arc::clone(&fixture.store);
    let holder = std::thread::spawn(move || {
        let _held = store.lock().expect("store");
        locked.0.send(()).expect("signal");
        release.1.recv().ok();
    });
    locked.1.recv().expect("locked");
    let report = tokio::time::timeout(std::time::Duration::from_secs(30), engine.back_up(NOW))
        .await
        .expect("not blocked by the store lock")
        .expect("backup");
    release.0.send(()).expect("release");
    holder.join().expect("holder");
    assert!(report.verified);
}

#[tokio::test]
async fn a_restore_clears_what_a_killed_restore_left() {
    let fixture = Fixture::new();
    let engine = fixture.engine("backup password");
    engine.back_up(NOW).await.expect("backup");
    let target = tempfile::tempdir().expect("target");
    std::fs::create_dir_all(target.path().join(".incoming/mail")).expect("leftover");
    std::fs::write(target.path().join(".incoming/keys"), b"half").expect("leftover");
    engine.restore(None, target.path()).await.expect("restore");
    assert!(!target.path().join(".incoming").exists());
    assert_eq!(
        std::fs::read(target.path().join("keys")).expect("keys"),
        [7_u8; 64]
    );
    let missing = target.path().join("missing");
    let refused = engine.restore(None, &missing).await.expect_err("missing");
    assert!(refused.to_string().contains("missing"), "{refused}");
}

#[tokio::test]
async fn a_failed_preparation_moves_nothing_into_place() {
    let fixture = Fixture::new();
    let engine = fixture.engine("backup password");
    engine.back_up(NOW).await.expect("backup");
    let target = tempfile::tempdir().expect("target");
    let refused = engine
        .restore_prepared(None, target.path(), |incoming| {
            assert!(
                incoming.join("keys").is_file(),
                "prepared where it was written"
            );
            Err(BackupError::Local("newer schema".to_owned()))
        })
        .await;
    assert!(refused.is_err());
    assert_eq!(std::fs::read_dir(target.path()).expect("target").count(), 0);
    engine.restore(None, target.path()).await.expect("retry");
}
