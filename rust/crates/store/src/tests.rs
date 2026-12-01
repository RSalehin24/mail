//! Storage behaviour, including the state each interrupted delivery step leaves behind.

use mailadmin_core::Address;
use proptest::prelude::*;
use tempfile::TempDir;

use crate::{
    Flags, FolderId, NewMessage, Quarantined, RepairReport, Restored, Store, StoreError, Uid,
};

pub(crate) const NOW: i64 = 1_764_000_000;

pub(crate) struct Fixture {
    pub(crate) directory: TempDir,
    pub(crate) store: Store,
    pub(crate) inbox: FolderId,
}

pub(crate) fn address(text: &str) -> Address {
    Address::parse(text).expect("valid address")
}

pub(crate) fn fixture() -> Fixture {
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

pub(crate) fn message(bytes: &[u8]) -> NewMessage<'_> {
    NewMessage {
        bytes,
        internal_date: NOW,
        flags: Flags::default(),
    }
}

impl Fixture {
    pub(crate) fn reopen(self) -> Self {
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
    assert_eq!(report.quarantined_files, 1);
    assert!(
        fixture
            .store
            .messages(fixture.inbox)
            .expect("list")
            .is_empty()
    );
}

#[test]
fn a_crash_after_publishing_is_quarantined_so_the_retry_is_not_a_duplicate() {
    let fixture = fixture();
    let mailbox = fixture.store.mailbox_of(fixture.inbox).expect("mailbox");
    let staged = fixture.store.files.stage(b"unacknowledged").expect("stage");
    fixture
        .store
        .files
        .publish(&staged, &mailbox)
        .expect("publish");
    let mut fixture = fixture.reopen();
    assert_eq!(fixture.store.repair().expect("repair").quarantined_files, 1);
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
            missing_files: vec![file],
            ..RepairReport::default()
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

pub(crate) fn files_below(directory: &std::path::Path) -> usize {
    std::fs::read_dir(directory).map_or(0, |entries| {
        entries
            .flatten()
            .map(|entry| match entry.file_type() {
                Ok(kind) if kind.is_dir() => files_below(&entry.path()),
                _ => 1,
            })
            .sum()
    })
}

#[test]
fn a_second_store_on_the_same_directory_is_refused() {
    let fixture = fixture();
    assert!(matches!(
        Store::open(fixture.directory.path()),
        Err(StoreError::InUse)
    ));
}

#[test]
fn simultaneous_first_opens_never_fail_for_any_other_reason() {
    for _ in 0..20 {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path();
        std::thread::scope(|scope| {
            let openers: Vec<_> = (0..4).map(|_| scope.spawn(|| Store::open(path))).collect();
            for opener in openers {
                let result = opener.join().expect("thread");
                assert!(
                    matches!(result, Ok(_) | Err(StoreError::InUse)),
                    "{result:?}"
                );
            }
        });
    }
}

#[test]
fn a_lost_or_empty_database_beside_mail_stops_the_start_and_keeps_the_mail() {
    for truncate in [false, true] {
        let mut fixture = fixture();
        fixture
            .store
            .deliver(fixture.inbox, message(b"precious"))
            .expect("deliver");
        let Fixture {
            directory, store, ..
        } = fixture;
        drop(store);
        for name in ["mailadmin.db", "mailadmin.db-wal", "mailadmin.db-shm"] {
            let _ = std::fs::remove_file(directory.path().join(name));
        }
        if truncate {
            std::fs::write(directory.path().join("mailadmin.db"), b"").expect("truncate");
        }
        let reopened = Store::open(directory.path());
        assert!(
            matches!(reopened, Err(StoreError::DatabaseMissing)),
            "{reopened:?}"
        );
        assert_eq!(files_below(&directory.path().join("mail")), 1);
    }
}

#[test]
fn an_older_database_never_destroys_newer_mail() {
    let mut fixture = fixture();
    fixture
        .store
        .deliver(fixture.inbox, message(b"old"))
        .expect("deliver");
    let saved = fixture.directory.path().join("saved.db");
    let target = saved.to_str().expect("utf8").to_owned();
    fixture
        .store
        .connection
        .execute("VACUUM INTO ?1", [target])
        .expect("copy");
    fixture
        .store
        .deliver(fixture.inbox, message(b"newer"))
        .expect("deliver");
    let Fixture {
        directory,
        store,
        inbox,
    } = fixture;
    drop(store);
    for name in ["mailadmin.db-wal", "mailadmin.db-shm"] {
        let _ = std::fs::remove_file(directory.path().join(name));
    }
    std::fs::rename(saved, directory.path().join("mailadmin.db")).expect("restore");
    let mut store = Store::open(directory.path()).expect("open");
    assert_eq!(store.repair().expect("repair").quarantined_files, 1);
    assert_eq!(files_below(&directory.path().join("quarantine")), 1);
    assert_eq!(store.read(inbox, Uid(1)).expect("read"), b"old");
}

#[test]
fn repair_never_follows_links_or_touches_what_it_did_not_create() {
    let mut fixture = fixture();
    let outside = tempfile::tempdir().expect("outside");
    let important = outside.path().join("0".repeat(32));
    std::fs::write(&important, b"keep").expect("write");
    let mail = fixture.directory.path().join("mail");
    std::os::unix::fs::symlink(outside.path(), mail.join("link@rsalehin24.me"))
        .expect("directory link");
    std::os::unix::fs::symlink("..", mail.join("up@rsalehin24.me")).expect("parent link");
    std::fs::write(mail.join(".keep"), b"").expect("stray file");
    std::fs::create_dir_all(mail.join("mail@rsalehin24.me.bak copy")).expect("stray directory");
    std::fs::create_dir_all(mail.join("mail@rsalehin24.me/sub")).expect("nested directory");
    std::os::unix::fs::symlink(
        &important,
        mail.join("mail@rsalehin24.me").join("a".repeat(32)),
    )
    .expect("file link");
    let non_utf8 = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"bad\xff");
    std::fs::write(mail.join("mail@rsalehin24.me").join(non_utf8), b"x").expect("non-utf8");
    fixture.store.files.stage(b"leftover").expect("stage");

    let report = fixture.store.repair().expect("repair");
    assert_eq!(report.quarantined_files, 1);
    assert_eq!(
        report.unexpected_entries.len(),
        7,
        "{:?}",
        report.unexpected_entries
    );
    assert_eq!(std::fs::read(&important).expect("untouched"), b"keep");
    assert!(fixture.directory.path().join("mailadmin.db").is_file());
}

#[test]
fn a_failed_publish_leaves_no_partial_files() {
    let mut fixture = fixture();
    let mailbox = fixture.store.mailbox_of(fixture.inbox).expect("mailbox");
    let blocker = fixture.directory.path().join("mail").join(mailbox);
    std::fs::write(&blocker, b"not a directory").expect("block");
    assert!(fixture.store.deliver(fixture.inbox, message(b"x")).is_err());
    assert_eq!(files_below(&fixture.directory.path().join("mail/tmp")), 0);
}

#[test]
fn a_failed_row_removes_the_published_file() {
    let mut fixture = fixture();
    fixture
        .store
        .connection
        .execute(
            "UPDATE folders SET uidnext = 4294967295 WHERE id = ?1",
            [fixture.inbox.0],
        )
        .expect("exhaust");
    let result = fixture.store.deliver(fixture.inbox, message(b"x"));
    assert!(
        matches!(result, Err(StoreError::UidExhausted)),
        "{result:?}"
    );
    assert_eq!(files_below(&fixture.directory.path().join("mail")), 0);
}

#[test]
fn the_database_is_private_and_corruption_is_detected() {
    use std::os::unix::fs::PermissionsExt;
    let mut fixture = fixture();
    let database = fixture.directory.path().join("mailadmin.db");
    let mode = std::fs::metadata(database)
        .expect("metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let uid = fixture
        .store
        .deliver(fixture.inbox, message(b"intact"))
        .expect("deliver");
    let file = fixture
        .store
        .messages(fixture.inbox)
        .expect("list")
        .pop()
        .expect("one")
        .file;
    std::fs::write(fixture.store.files.path(&file), b"int").expect("truncate");
    assert!(matches!(
        fixture.store.read(fixture.inbox, uid),
        Err(StoreError::Corrupt)
    ));
}

#[test]
fn an_invalid_primary_domain_is_refused_and_case_is_folded() {
    let mut fixture = fixture();
    let invalid = fixture.store.ensure_primary_domain("not a domain", NOW);
    assert!(matches!(invalid, Err(StoreError::InvalidDomain)));
    fixture
        .store
        .ensure_primary_domain("RSalehin24.me", NOW)
        .expect("same domain");
}

/// Delivers two messages, then puts back a copy of the database made between them.
fn with_older_database() -> Fixture {
    let mut fixture = fixture();
    fixture
        .store
        .deliver(fixture.inbox, message(b"old"))
        .expect("deliver");
    let saved = fixture.directory.path().join("saved.db");
    let target = saved.to_str().expect("utf8").to_owned();
    fixture
        .store
        .connection
        .execute("VACUUM INTO ?1", [target])
        .expect("copy");
    fixture
        .store
        .deliver(fixture.inbox, message(b"newer"))
        .expect("deliver");
    let Fixture {
        directory,
        store,
        inbox,
    } = fixture;
    drop(store);
    for name in ["mailadmin.db-wal", "mailadmin.db-shm"] {
        let _ = std::fs::remove_file(directory.path().join(name));
    }
    std::fs::rename(saved, directory.path().join("mailadmin.db")).expect("restore");
    let mut store = Store::open(directory.path()).expect("open");
    store.repair().expect("repair");
    Fixture {
        directory,
        store,
        inbox,
    }
}

fn only_entry(fixture: &Fixture) -> Quarantined {
    let mut entries = fixture.store.quarantined().expect("list");
    assert_eq!(entries.len(), 1, "{entries:?}");
    entries.pop().expect("entry")
}

#[test]
fn quarantined_mail_returns_to_its_owner_under_a_new_uid() {
    let mut fixture = with_older_database();
    let entry = only_entry(&fixture);
    assert_eq!(entry.owner, Some(address("mail@rsalehin24.me")));
    assert_eq!(entry.size, 5);
    let restored = fixture
        .store
        .restore_quarantined(&entry.id, None)
        .expect("restore");
    assert_eq!(restored, Restored::Delivered(Uid(2)));
    assert_eq!(
        fixture.store.read(fixture.inbox, Uid(2)).expect("read"),
        b"newer"
    );
    assert!(fixture.store.quarantined().expect("list").is_empty());
}

#[test]
fn restoring_mail_the_mailbox_already_has_does_not_duplicate_it() {
    let mut fixture = with_older_database();
    fixture
        .store
        .deliver(fixture.inbox, message(b"newer"))
        .expect("sender retried");
    let id = only_entry(&fixture).id;
    let restored = fixture
        .store
        .restore_quarantined(&id, None)
        .expect("restore");
    assert_eq!(restored, Restored::AlreadyPresent);
    assert_eq!(
        fixture.store.messages(fixture.inbox).expect("list").len(),
        2
    );
    assert!(fixture.store.quarantined().expect("list").is_empty());
}

#[test]
fn a_half_written_file_needs_a_named_mailbox() {
    let mut fixture = fixture();
    fixture.store.files.stage(b"partial").expect("stage");
    fixture.store.repair().expect("repair");
    let entry = only_entry(&fixture);
    assert_eq!(entry.owner, None);
    let refused = fixture.store.restore_quarantined(&entry.id, None);
    assert!(matches!(refused, Err(StoreError::NoOwner)));
    let target = address("mail@rsalehin24.me");
    fixture
        .store
        .restore_quarantined(&entry.id, Some(&target))
        .expect("restore");
    assert_eq!(
        fixture.store.read(fixture.inbox, Uid(1)).expect("read"),
        b"partial"
    );
}

#[test]
fn a_failed_restore_keeps_the_quarantine_copy() {
    let mut fixture = with_older_database();
    let id = only_entry(&fixture).id;
    let stranger = address("gone@rsalehin24.me");
    let missing_account = fixture.store.restore_quarantined(&id, Some(&stranger));
    assert!(matches!(missing_account, Err(StoreError::NotFound)));
    for hostile in [
        "../mailadmin.db",
        "tmp/../../lock",
        "",
        "mail@rsalehin24.me/nothing",
    ] {
        let result = fixture.store.restore_quarantined(hostile, None);
        assert!(matches!(result, Err(StoreError::NotFound)), "{hostile}");
    }
    assert_eq!(only_entry(&fixture).id, id);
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

#[test]
fn a_password_hash_belongs_to_its_account_only() {
    let mut fixture = fixture();
    let mailbox = address("mail@rsalehin24.me");
    let nobody = address("nobody@rsalehin24.me");
    assert_eq!(fixture.store.password_hash(&mailbox).expect("query"), None);
    fixture
        .store
        .set_password_hash(&mailbox, "hash", NOW)
        .expect("set");
    let mut fixture = fixture.reopen();
    let stored = fixture.store.password_hash(&mailbox).expect("query");
    assert_eq!(stored.as_deref(), Some("hash"));
    assert_eq!(fixture.store.password_hash(&nobody).expect("query"), None);
    assert!(matches!(
        fixture.store.set_password_hash(&nobody, "hash", NOW),
        Err(StoreError::NotFound)
    ));
}

#[test]
fn copies_reach_every_folder_or_none() {
    let mut fixture = fixture();
    let other = fixture
        .store
        .create_account(&address("other@rsalehin24.me"), NOW)
        .expect("account");
    let other_inbox = fixture.store.folder_id(other, "INBOX").expect("query");
    let other_inbox = other_inbox.expect("inbox");
    let inbox = fixture.inbox;

    let uids = fixture
        .store
        .deliver_copies(&[inbox, other_inbox], message(b"both"))
        .expect("deliver");
    assert_eq!(uids, [Uid(1), Uid(1)]);

    let failed = fixture
        .store
        .deliver_copies(&[inbox, FolderId(999)], message(b"neither"));
    assert!(matches!(failed, Err(StoreError::NotFound)));
    assert_eq!(fixture.store.messages(inbox).expect("list").len(), 1);
    assert_eq!(files_below(&fixture.directory.path().join("mail")), 2);
}
