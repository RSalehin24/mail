//! Damaged or partly restored data: nothing good may be lost while putting it right.

use std::fs;
use std::path::PathBuf;

use crate::tests::{Fixture, fixture, message};
use crate::{Flags, Restored, Store, StoreError};

const BOX: &str = "mail@rsalehin24.me";

fn mailbox(fixture: &Fixture) -> PathBuf {
    fixture.directory.path().join("mail").join(BOX)
}

fn files_in(directory: PathBuf) -> Vec<PathBuf> {
    fs::read_dir(directory)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default()
}

/// A copy of one delivered message, set aside in quarantine, beside the recorded file.
fn with_quarantined_copy() -> (Fixture, PathBuf, String) {
    let mut fixture = fixture();
    fixture
        .store
        .deliver(fixture.inbox, message(b"precious"))
        .expect("deliver");
    let recorded = files_in(mailbox(&fixture)).pop().expect("recorded file");
    let name = "a".repeat(32);
    fs::write(mailbox(&fixture).join(&name), b"precious").expect("copy");
    fixture.store.repair().expect("repair");
    (fixture, recorded, format!("{BOX}/{name}"))
}

fn readable_copies(fixture: &Fixture) -> usize {
    let messages = fixture.store.messages(fixture.inbox).expect("list");
    messages
        .iter()
        .filter(|entry| {
            fixture
                .store
                .read(fixture.inbox, entry.uid)
                .is_ok_and(|bytes| bytes == b"precious")
        })
        .count()
}

#[test]
fn restore_delivers_when_the_recorded_file_is_gone() {
    let (mut fixture, recorded, id) = with_quarantined_copy();
    fs::remove_file(recorded).expect("lose");
    let outcome = fixture
        .store
        .restore_quarantined(&id, None)
        .expect("restore");
    assert!(matches!(outcome, Restored::Delivered(_)), "{outcome:?}");
    assert_eq!(readable_copies(&fixture), 1);
}

#[test]
fn restore_delivers_when_the_recorded_file_is_damaged() {
    let (mut fixture, recorded, id) = with_quarantined_copy();
    fs::write(recorded, b"prec").expect("truncate");
    let outcome = fixture
        .store
        .restore_quarantined(&id, None)
        .expect("restore");
    assert!(matches!(outcome, Restored::Delivered(_)), "{outcome:?}");
    assert_eq!(readable_copies(&fixture), 1);
}

#[test]
fn restore_does_not_count_a_copy_that_is_about_to_be_expunged() {
    let (mut fixture, _, id) = with_quarantined_copy();
    let uid = fixture
        .store
        .messages(fixture.inbox)
        .expect("list")
        .first()
        .expect("message")
        .uid;
    fixture
        .store
        .set_flags(fixture.inbox, uid, Flags::DELETED)
        .expect("flag");
    let outcome = fixture
        .store
        .restore_quarantined(&id, None)
        .expect("restore");
    assert!(matches!(outcome, Restored::Delivered(_)), "{outcome:?}");
}

#[test]
fn a_database_without_a_schema_beside_mail_stops_the_start() {
    let mut fixture = fixture();
    let database = fixture.directory.path().join("mailadmin.db");
    fixture
        .store
        .deliver(fixture.inbox, message(b"precious"))
        .expect("deliver");
    // The main file copied without its log, before the first checkpoint: a header, no tables.
    let main_file_only = fs::read(&database).expect("copy");
    let Fixture {
        directory, store, ..
    } = fixture;
    drop(store);
    for name in ["mailadmin.db-wal", "mailadmin.db-shm"] {
        let _ = fs::remove_file(directory.path().join(name));
    }
    fs::write(&database, &main_file_only).expect("restore");

    let reopened = Store::open(directory.path());

    assert!(
        matches!(reopened, Err(StoreError::DatabaseMissing)),
        "{reopened:?}"
    );
    assert_eq!(files_in(directory.path().join("mail").join(BOX)).len(), 1);
}

#[test]
fn a_second_quarantine_of_one_name_keeps_the_first_copy() {
    let mut fixture = fixture();
    let name = "a".repeat(32);
    fs::create_dir_all(mailbox(&fixture)).expect("directory");
    fs::write(mailbox(&fixture).join(&name), b"the complete original").expect("write");
    fixture.store.repair().expect("repair");
    fs::write(mailbox(&fixture).join(&name), b"").expect("write again");
    fixture.store.repair().expect("repair");

    let quarantine = fixture.directory.path().join("quarantine").join(BOX);
    let mut contents: Vec<Vec<u8>> = files_in(quarantine)
        .iter()
        .map(|path| fs::read(path).expect("read"))
        .collect();
    contents.sort();
    assert_eq!(contents, [b"".to_vec(), b"the complete original".to_vec()]);
    assert_eq!(fixture.store.quarantined().expect("list").len(), 2);
}
