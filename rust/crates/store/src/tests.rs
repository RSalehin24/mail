//! Storage behaviour, including the state each interrupted delivery step leaves behind.

use mailadmin_core::Address;
use proptest::prelude::*;
use tempfile::TempDir;

use crate::{Flags, FolderId, NewMessage, RepairReport, Store, StoreError, Uid};

const NOW: i64 = 1_764_000_000;

struct Fixture {
    directory: TempDir,
    store: Store,
    inbox: FolderId,
}

fn address(text: &str) -> Address {
    Address::parse(text).expect("valid address")
}

fn fixture() -> Fixture {
    let directory = tempfile::tempdir().expect("temporary directory");
    let mut store = Store::open(directory.path()).expect("open");
    store
        .ensure_primary_domain("rsalehin24.me", NOW)
        .expect("domain");
    let account = store
        .create_account(&address("mail@rsalehin24.me"), NOW)
        .expect("account");
    let inbox = store
        .folders(account)
        .expect("folders")
        .first()
        .expect("inbox")
        .id;
    Fixture {
        directory,
        store,
        inbox,
    }
}

fn message(bytes: &[u8]) -> NewMessage<'_> {
    NewMessage {
        bytes,
        internal_date: NOW,
        flags: Flags::default(),
    }
}

impl Fixture {
    fn reopen(self) -> Self {
        let Self {
            directory,
            store,
            inbox,
        } = self;
        drop(store);
        let store = Store::open(directory.path()).expect("reopen");
        Self {
            directory,
            store,
            inbox,
        }
    }
}

#[test]
fn a_new_account_has_the_six_folders_with_distinct_uidvalidity() {
    let mut fixture = fixture();
    let account = fixture
        .store
        .create_account(&address("two@rsalehin24.me"), NOW)
        .expect("account");
    let folders = fixture.store.folders(account).expect("folders");
    let names: Vec<_> = folders.iter().map(|folder| folder.name.as_str()).collect();
    assert_eq!(
        names,
        ["INBOX", "Sent", "Trash", "Junk", "Drafts", "Archive"]
    );
    let mut values: Vec<_> = folders.iter().map(|folder| folder.uidvalidity).collect();
    values.sort_unstable();
    values.dedup();
    assert_eq!(values.len(), 6);
}

#[test]
fn duplicate_accounts_and_unknown_domains_are_refused() {
    let mut fixture = fixture();
    let duplicate = fixture
        .store
        .create_account(&address("Mail@RSalehin24.me"), NOW);
    assert!(matches!(duplicate, Err(StoreError::AccountExists)));
    let foreign = fixture.store.create_account(&address("a@example.org"), NOW);
    assert!(matches!(foreign, Err(StoreError::UnknownDomain)));
}

#[test]
fn delivered_mail_survives_reopening_unchanged() {
    let mut fixture = fixture();
    let bytes = b"Subject: x\r\n\r\n.\r\nbinary \x00\xff\r\n";
    let uid = fixture
        .store
        .deliver(fixture.inbox, message(bytes))
        .expect("deliver");
    let fixture = fixture.reopen();
    assert_eq!(fixture.store.read(fixture.inbox, uid).expect("read"), bytes);
    let stored = fixture.store.messages(fixture.inbox).expect("list");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored.first().expect("one").size, bytes.len() as u64);
}

#[test]
fn uids_increase_and_are_not_reused_after_removal() {
    let mut fixture = fixture();
    let first = fixture
        .store
        .deliver(fixture.inbox, message(b"1"))
        .expect("deliver");
    let second = fixture
        .store
        .deliver(fixture.inbox, message(b"2"))
        .expect("deliver");
    fixture.store.remove(fixture.inbox, second).expect("remove");
    let third = fixture
        .store
        .deliver(fixture.inbox, message(b"3"))
        .expect("deliver");
    assert_eq!((first, second, third), (Uid(1), Uid(2), Uid(3)));
}

#[test]
fn flags_are_replaced_and_unknown_messages_reported() {
    let mut fixture = fixture();
    let uid = fixture
        .store
        .deliver(fixture.inbox, message(b"x"))
        .expect("deliver");
    let flags = Flags::SEEN.with(Flags::FLAGGED);
    fixture
        .store
        .set_flags(fixture.inbox, uid, flags)
        .expect("flags");
    let stored = fixture.store.messages(fixture.inbox).expect("list");
    assert!(stored.first().expect("one").flags.contains(Flags::SEEN));
    let missing = fixture.store.set_flags(fixture.inbox, Uid(99), flags);
    assert!(matches!(missing, Err(StoreError::NotFound)));
    assert!(matches!(
        fixture.store.read(fixture.inbox, Uid(99)),
        Err(StoreError::NotFound)
    ));
}

#[test]
fn delivery_to_a_missing_folder_leaves_no_file() {
    let mut fixture = fixture();
    let result = fixture.store.deliver(FolderId(9999), message(b"x"));
    assert!(matches!(result, Err(StoreError::NotFound)));
    assert_eq!(
        fixture.store.repair().expect("repair"),
        RepairReport::default()
    );
}

#[test]
fn a_crash_after_staging_leaves_nothing_behind() {
    let fixture = fixture();
    fixture.store.files.stage(b"half").expect("stage");
    let mut fixture = fixture.reopen();
    let report = fixture.store.repair().expect("repair");
    assert_eq!(report.removed_files, 1);
    assert!(
        fixture
            .store
            .messages(fixture.inbox)
            .expect("list")
            .is_empty()
    );
}

#[test]
fn a_crash_after_publishing_is_removed_so_the_retry_is_not_a_duplicate() {
    let fixture = fixture();
    let account = fixture.store.account_of(fixture.inbox).expect("account");
    let staged = fixture.store.files.stage(b"unacknowledged").expect("stage");
    fixture
        .store
        .files
        .publish(&staged, account)
        .expect("publish");
    let mut fixture = fixture.reopen();
    assert_eq!(fixture.store.repair().expect("repair").removed_files, 1);
    fixture
        .store
        .deliver(fixture.inbox, message(b"unacknowledged"))
        .expect("retry");
    assert_eq!(
        fixture.store.messages(fixture.inbox).expect("list").len(),
        1
    );
}

#[test]
fn repair_keeps_recorded_mail_and_reports_missing_files_without_dropping_rows() {
    let mut fixture = fixture();
    let kept = fixture
        .store
        .deliver(fixture.inbox, message(b"kept"))
        .expect("deliver");
    let lost = fixture
        .store
        .deliver(fixture.inbox, message(b"lost"))
        .expect("deliver");
    let file = fixture
        .store
        .messages(fixture.inbox)
        .expect("list")
        .pop()
        .expect("last")
        .file;
    std::fs::remove_file(fixture.store.files.path(&file)).expect("remove file");
    let report = fixture.store.repair().expect("repair");
    assert_eq!(
        report,
        RepairReport {
            removed_files: 0,
            missing_files: vec![file]
        }
    );
    assert_eq!(
        fixture.store.read(fixture.inbox, kept).expect("read"),
        b"kept"
    );
    assert!(fixture.store.read(fixture.inbox, lost).is_err());
    assert_eq!(
        fixture.store.messages(fixture.inbox).expect("list").len(),
        2
    );
}

#[test]
fn files_and_directories_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let mut fixture = fixture();
    fixture
        .store
        .deliver(fixture.inbox, message(b"x"))
        .expect("deliver");
    let file = fixture
        .store
        .messages(fixture.inbox)
        .expect("list")
        .pop()
        .expect("one")
        .file;
    let path = fixture.store.files.path(&file);
    let mode = |path: &std::path::Path| {
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().expect("parent")), 0o700);
}

#[test]
fn a_database_from_a_newer_version_is_refused() {
    let fixture = fixture();
    fixture
        .store
        .connection
        .pragma_update(None, "user_version", 99)
        .expect("set");
    let Fixture {
        directory, store, ..
    } = fixture;
    drop(store);
    let reopened = Store::open(directory.path());
    assert!(matches!(
        reopened,
        Err(StoreError::NewerSchema { found: 99, .. })
    ));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn stored_messages_always_match_the_deliveries(
        operations in proptest::collection::vec((any::<bool>(), 0_usize..8), 1..24)
    ) {
    let mut fixture = fixture();
        let mut expected: Vec<(Uid, Vec<u8>)> = Vec::new();
        let mut highest = 0_u32;
        for (number, (remove, pick)) in operations.into_iter().enumerate() {
            if remove && !expected.is_empty() {
                let (uid, _) = expected.remove(pick % expected.len());
                fixture.store.remove(fixture.inbox, uid).expect("remove");
            } else {
                let bytes = format!("message {number}").into_bytes();
                let uid = fixture.store.deliver(fixture.inbox, message(&bytes)).expect("deliver");
                prop_assert!(uid.0 > highest);
                highest = uid.0;
                expected.push((uid, bytes));
            }
        }
        let listed = fixture.store.messages(fixture.inbox).expect("list");
        prop_assert_eq!(listed.len(), expected.len());
        for (uid, bytes) in expected {
            prop_assert_eq!(fixture.store.read(fixture.inbox, uid).expect("read"), bytes);
        }
        prop_assert_eq!(fixture.store.repair().expect("repair"), RepairReport::default());
    }
}
