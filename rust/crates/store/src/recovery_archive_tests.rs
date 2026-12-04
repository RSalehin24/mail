//! Deleted mailboxes: archive, delete, list, restore and expiry.

use crate::tests::{NOW, address, fixture, message};
use crate::{Deletion, Flags, Operation, Outcome, StoreError};

const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

fn deletion<'a>(mailbox: &'a mailadmin_core::Address, id: &'a str) -> Deletion<'a> {
    Deletion {
        operation: Operation {
            request_id: id,
            address: mailbox,
            now: NOW,
        },
        id,
        retention: "7_days",
        deadline: Some(NOW + 7 * 86_400),
        policy_revision: 1,
    }
}

#[test]
fn a_deleted_mailbox_comes_back_with_its_folders_flags_and_mail() {
    let mut fixture = fixture();
    let mailbox = address("mail@rsalehin24.me");
    let store = &mut fixture.store;
    let account = store
        .find_account(&mailbox)
        .expect("find")
        .expect("account");
    store
        .create_folder(account, "Projects/2026", NOW)
        .expect("folder");
    let projects = store
        .folder_id(account, "Projects/2026")
        .expect("read")
        .expect("folder");
    let uid = store
        .deliver(fixture.inbox, message(b"Subject: one\r\n\r\nfirst\r\n"))
        .expect("deliver");
    store
        .set_flags(fixture.inbox, uid, Flags::SEEN.with(Flags::FLAGGED))
        .expect("flags");
    store
        .set_keywords(fixture.inbox, uid, &["$Important".to_owned()])
        .expect("keywords");
    store
        .deliver(projects, message(b"Subject: two\r\n\r\nsecond\r\n"))
        .expect("deliver");

    let plain = store.export_mailbox(&mailbox, ID).expect("export");
    let sealed: Vec<u8> = plain.iter().map(|byte| byte ^ 0x5a).collect();
    let done = store
        .delete_to_archive(&deletion(&mailbox, ID), &sealed)
        .expect("delete");
    assert_eq!(done, Outcome::Done);
    assert!(store.find_account(&mailbox).expect("find").is_none());
    let again = store
        .delete_to_archive(&deletion(&mailbox, ID), &sealed)
        .expect("repeat");
    assert_eq!(again, Outcome::Repeated);
    let (records, total) = store.recovery_page((0, 10)).expect("page");
    assert_eq!(total, 1);
    let record = records.first().expect("record");
    assert_eq!(
        (record.state.as_str(), record.email.as_str()),
        ("deleted", "mail@rsalehin24.me")
    );

    let (_, read) = store.recovery_archive(ID, NOW + 1).expect("archive");
    assert_eq!(read, sealed);
    let opened: Vec<u8> = read.iter().map(|byte| byte ^ 0x5a).collect();
    let restored = store
        .restore_mailbox(ID, &opened, NOW + 2)
        .expect("restore");
    assert_eq!(restored, mailbox);
    let account = store
        .find_account(&mailbox)
        .expect("find")
        .expect("account");
    let inbox = store
        .folder_id(account, "INBOX")
        .expect("read")
        .expect("inbox");
    let inbox_messages = store.messages(inbox).expect("messages");
    let first = inbox_messages.first().expect("first");
    assert_eq!(first.flags, Flags::SEEN.with(Flags::FLAGGED));
    assert_eq!(first.keywords, ["$Important"]);
    let projects = store
        .folder_id(account, "Projects/2026")
        .expect("read")
        .expect("folder");
    let body = store.read(projects, crate::Uid(1)).expect("read");
    assert_eq!(body, b"Subject: two\r\n\r\nsecond\r\n");
    assert!(store.password_hash(&mailbox).expect("hash").is_none());
    assert!(matches!(
        store.restore_mailbox(ID, &opened, NOW + 3),
        Err(StoreError::RecoveryUnavailable)
    ));
}

#[test]
fn an_altered_archive_or_a_taken_address_restores_nothing() {
    let mut fixture = fixture();
    let mailbox = address("mail@rsalehin24.me");
    let store = &mut fixture.store;
    store
        .deliver(fixture.inbox, message(b"Subject: one\r\n\r\nfirst\r\n"))
        .expect("deliver");
    let plain = store.export_mailbox(&mailbox, ID).expect("export");
    store
        .delete_to_archive(&deletion(&mailbox, ID), &plain)
        .expect("delete");
    assert!(store.restore_mailbox(ID, b"not an archive", NOW).is_err());
    assert!(store.find_account(&mailbox).expect("find").is_none());
    store.create_account(&mailbox, NOW).expect("taken again");
    assert!(matches!(
        store.restore_mailbox(ID, &plain, NOW),
        Err(StoreError::AccountExists)
    ));
    let record = store.recovery_record(ID).expect("read").expect("record");
    assert_eq!(record.state, "deleted");
}

#[test]
fn archives_go_at_their_deadline() {
    let mut fixture = fixture();
    let mailbox = address("mail@rsalehin24.me");
    let store = &mut fixture.store;
    let plain = store.export_mailbox(&mailbox, ID).expect("export");
    store
        .delete_to_archive(&deletion(&mailbox, ID), &plain)
        .expect("delete");
    let deadline = NOW + 7 * 86_400;
    assert_eq!(store.expire_archives(deadline - 1).expect("expire"), 0);
    assert_eq!(store.expire_archives(deadline).expect("expire"), 1);
    assert_eq!(store.recovery_page((0, 10)).expect("page").1, 0);
    assert!(matches!(
        store.recovery_archive(ID, deadline),
        Err(StoreError::RecoveryUnavailable)
    ));
    assert!(
        !fixture
            .directory
            .path()
            .join("archive")
            .join(format!("{ID}.enc"))
            .exists()
    );
}

#[test]
fn the_policy_changes_only_from_its_current_revision() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    let mut policy = store.recovery_policy().expect("policy");
    assert_eq!(
        (
            policy.revision,
            policy.enabled,
            policy.default_retention.as_str()
        ),
        (1, true, "7_days")
    );
    policy.default_retention = "30_days".to_owned();
    policy.protected = vec![("mail@rsalehin24.me".to_owned(), "notices".to_owned())];
    let saved = store.set_recovery_policy(&policy).expect("save");
    assert_eq!(saved.revision, 2);
    assert_eq!(saved.protected, policy.protected);
    assert!(matches!(
        store.set_recovery_policy(&policy),
        Err(StoreError::RevisionChanged)
    ));
}

#[test]
fn a_snapshot_neither_waits_for_nor_sees_an_open_write() {
    let fixture = fixture();
    let directory = fixture.directory.path();
    let writer = rusqlite::Connection::open(directory.join(crate::DATABASE_FILE)).expect("open");
    writer
        .execute_batch("BEGIN IMMEDIATE; CREATE TABLE unfinished(x);")
        .expect("write");
    let copy = directory.join("copy.db");
    crate::snapshot_database(directory, &copy).expect("snapshot during a write");
    let copied = rusqlite::Connection::open(&copy).expect("copy");
    let tables: i64 = copied
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name = 'unfinished'",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(tables, 0);
    writer.execute_batch("ROLLBACK").expect("rollback");
}

#[test]
fn a_snapshot_lists_exactly_the_files_its_database_refers_to() {
    let mut fixture = fixture();
    let mailbox = address("mail@rsalehin24.me");
    let store = &mut fixture.store;
    store
        .deliver(fixture.inbox, message(b"Subject: one\r\n\r\nfirst\r\n"))
        .expect("deliver");
    let copy = fixture.directory.path().join("copy.db");
    let files = crate::snapshot_database(fixture.directory.path(), &copy).expect("snapshot");
    assert_eq!(files.len(), 1);
    let file = files.first().expect("file");
    assert!(file.starts_with("mail/mail@rsalehin24.me/"), "{file}");
    assert!(fixture.directory.path().join(file).is_file());
    let plain = store.export_mailbox(&mailbox, ID).expect("export");
    store
        .delete_to_archive(&deletion(&mailbox, ID), &plain)
        .expect("delete");
    let again = fixture.directory.path().join("again.db");
    let files = crate::snapshot_database(fixture.directory.path(), &again).expect("snapshot");
    assert_eq!(files, [format!("archive/{ID}.enc")]);
}

#[test]
fn a_crash_before_the_commit_leaves_nothing_that_blocks_or_leaks() {
    let mut fixture = fixture();
    let mailbox = address("mail@rsalehin24.me");
    let archive = fixture.directory.path().join("archive");
    std::fs::create_dir_all(&archive).expect("archive directory");
    // What a crash can leave: an orphan archive, plain copies and an unfinished write.
    for name in [
        format!("{ID}.enc"),
        format!(".export-{ID}"),
        format!(".export-{ID}-journal"),
        format!(".restore-{ID}"),
        format!("{ID}.partial"),
    ] {
        std::fs::write(archive.join(name), b"left").expect("leftover");
    }
    let report = fixture.store.repair().expect("repair");
    assert_eq!(report.archive_leftovers, 5);
    assert_eq!(std::fs::read_dir(&archive).expect("list").count(), 0);
    // An orphan from a crash does not stop the retry.
    std::fs::write(archive.join(format!("{ID}.enc")), b"orphan").expect("orphan");
    let store = &mut fixture.store;
    let plain = store.export_mailbox(&mailbox, ID).expect("export");
    let done = store
        .delete_to_archive(&deletion(&mailbox, ID), &plain)
        .expect("delete");
    assert_eq!(done, Outcome::Done);
    let (_, sealed) = store.recovery_archive(ID, NOW).expect("archive");
    assert_eq!(sealed, plain);
    assert_eq!(store.repair().expect("repair").archive_leftovers, 0);
}
