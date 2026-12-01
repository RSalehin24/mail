//! Folder and account lifecycle: names, protected folders, UID invariants and file removal.

use std::collections::HashSet;

use proptest::prelude::*;

use crate::tests::{Fixture, NOW, address, files_below, fixture, message};
use crate::{AccountId, Folder, FolderId, Store, StoreError, Uid};

fn account(store: &Store) -> AccountId {
    store
        .find_account(&address("mail@rsalehin24.me"))
        .expect("query")
        .expect("account")
}

fn named(store: &Store, name: &str) -> Option<Folder> {
    let folders = store.folders(account(store)).expect("folders");
    folders.into_iter().find(|folder| folder.name == name)
}

fn create(fixture: &mut Fixture, name: &str) -> Result<FolderId, StoreError> {
    let account = account(&fixture.store);
    fixture.store.create_folder(account, name, NOW)
}

fn rename(fixture: &mut Fixture, from: &str, to: &str) -> Result<(), StoreError> {
    let account = account(&fixture.store);
    fixture.store.rename_folder(account, from, to)
}

fn delete(fixture: &mut Fixture, name: &str) -> Result<(), StoreError> {
    let account = account(&fixture.store);
    fixture.store.delete_folder(account, name)
}

#[test]
fn a_created_folder_is_listed_once_and_refused_twice() {
    let mut fixture = fixture();
    let id = create(&mut fixture, "Projects/2026").expect("create");
    assert_eq!(
        named(&fixture.store, "Projects/2026").map(|f| f.id),
        Some(id)
    );
    assert!(matches!(
        create(&mut fixture, "Projects/2026"),
        Err(StoreError::FolderExists)
    ));
    assert!(matches!(
        create(&mut fixture, "inbox"),
        Err(StoreError::FolderExists)
    ));
}

#[test]
fn inbox_is_matched_without_regard_to_case_at_the_first_level() {
    let mut fixture = fixture();
    create(&mut fixture, "InBox/Receipts").expect("create");
    assert!(named(&fixture.store, "INBOX/Receipts").is_some());
}

#[test]
fn unacceptable_names_are_refused() {
    let mut fixture = fixture();
    let long = "a".repeat(256);
    for name in ["", "/a", "a/", "a//b", "a%", "a*b", "a\r\nb", "a\0", &long] {
        assert!(
            matches!(
                create(&mut fixture, name),
                Err(StoreError::InvalidFolderName)
            ),
            "{name:?}"
        );
    }
    create(&mut fixture, &"a".repeat(255)).expect("longest name");
}

#[test]
fn a_folder_for_a_missing_account_is_not_found() {
    let mut fixture = fixture();
    let missing = fixture.store.create_folder(AccountId(999), "x", NOW);
    assert!(matches!(missing, Err(StoreError::NotFound)));
}

#[test]
fn the_special_folders_cannot_be_renamed_or_deleted() {
    let mut fixture = fixture();
    for name in [
        "INBOX", "inbox", "Sent", "Trash", "Junk", "Drafts", "Archive",
    ] {
        assert!(
            matches!(delete(&mut fixture, name), Err(StoreError::ProtectedFolder)),
            "{name}"
        );
        assert!(
            matches!(
                rename(&mut fixture, name, "Elsewhere"),
                Err(StoreError::ProtectedFolder)
            ),
            "{name}"
        );
    }
}

#[test]
fn renaming_moves_children_and_keeps_uids_uidvalidity_and_mail() {
    let mut fixture = fixture();
    let parent = create(&mut fixture, "Work").expect("parent");
    create(&mut fixture, "Work/Old").expect("child");
    create(&mut fixture, "Workshop").expect("sibling with the same prefix");
    fixture
        .store
        .deliver(parent, message(b"Subject: kept\r\n\r\n"))
        .expect("deliver");
    let before = named(&fixture.store, "Work").expect("before");

    rename(&mut fixture, "Work", "Done/Work").expect("rename");

    let after = named(&fixture.store, "Done/Work").expect("after");
    assert_eq!(
        (after.id, after.uidvalidity, after.uidnext),
        (before.id, before.uidvalidity, before.uidnext)
    );
    assert!(named(&fixture.store, "Done/Work/Old").is_some());
    assert!(named(&fixture.store, "Workshop").is_some());
    assert!(named(&fixture.store, "Work").is_none());
    assert_eq!(
        fixture.store.read(parent, Uid(1)).expect("read"),
        b"Subject: kept\r\n\r\n"
    );
}

#[test]
fn a_refused_rename_changes_nothing() {
    let mut fixture = fixture();
    create(&mut fixture, "a").expect("a");
    create(&mut fixture, "a/x").expect("a/x");
    create(&mut fixture, "b/x").expect("b/x");
    assert!(matches!(
        rename(&mut fixture, "a", "b"),
        Err(StoreError::FolderExists)
    ));
    assert!(matches!(
        rename(&mut fixture, "a", "Sent"),
        Err(StoreError::FolderExists)
    ));
    assert!(matches!(
        rename(&mut fixture, "a", "a/b"),
        Err(StoreError::InvalidFolderName)
    ));
    assert!(matches!(
        rename(&mut fixture, "a", &"c".repeat(254)),
        Err(StoreError::InvalidFolderName)
    ));
    assert!(matches!(
        rename(&mut fixture, "missing", "c"),
        Err(StoreError::NotFound)
    ));
    assert!(named(&fixture.store, "a").is_some() && named(&fixture.store, "a/x").is_some());
}

#[test]
fn a_name_that_only_has_children_can_be_renamed() {
    let mut fixture = fixture();
    create(&mut fixture, "gone/child").expect("child");
    rename(&mut fixture, "gone", "here").expect("rename");
    assert!(named(&fixture.store, "here/child").is_some());
}

#[test]
fn deleting_removes_the_folder_and_its_files_but_keeps_children() {
    let mut fixture = fixture();
    let parent = create(&mut fixture, "Old").expect("parent");
    create(&mut fixture, "Old/Kept").expect("child");
    fixture
        .store
        .deliver(parent, message(b"Subject: x\r\n\r\n"))
        .expect("deliver");
    let mail = fixture.directory.path().join("mail");

    delete(&mut fixture, "Old").expect("delete");

    assert!(named(&fixture.store, "Old").is_none());
    assert!(named(&fixture.store, "Old/Kept").is_some());
    assert_eq!(files_below(&mail), 0);
    assert!(matches!(
        delete(&mut fixture, "Old"),
        Err(StoreError::NotFound)
    ));
}

#[test]
fn a_recreated_folder_gets_a_new_uidvalidity() {
    let mut fixture = fixture();
    create(&mut fixture, "again").expect("first");
    let first = named(&fixture.store, "again").expect("first");
    delete(&mut fixture, "again").expect("delete");
    let mut fixture = fixture.reopen();
    create(&mut fixture, "again").expect("second");
    let second = named(&fixture.store, "again").expect("second");
    assert!(second.uidvalidity > first.uidvalidity);
}

#[test]
fn deleting_an_account_removes_its_mail_and_nothing_else() {
    let mut fixture = fixture();
    let other = address("other@rsalehin24.me");
    let kept = fixture.store.create_account(&other, NOW).expect("other");
    let kept_inbox = fixture.store.folders(kept).expect("folders");
    let kept_inbox = kept_inbox.first().expect("inbox").id;
    for folder in [fixture.inbox, kept_inbox] {
        fixture
            .store
            .deliver(folder, message(b"Subject: x\r\n\r\n"))
            .expect("deliver");
    }
    let mailbox = address("mail@rsalehin24.me");

    fixture.store.delete_account(&mailbox).expect("delete");

    let mail = fixture.directory.path().join("mail");
    assert!(!mail.join(mailbox.as_str()).exists());
    assert_eq!(files_below(&mail), 1);
    assert_eq!(fixture.store.find_account(&mailbox).expect("query"), None);
    assert_eq!(fixture.store.messages(kept_inbox).expect("kept").len(), 1);
    assert!(matches!(
        fixture.store.delete_account(&mailbox),
        Err(StoreError::NotFound)
    ));
}

#[test]
fn an_account_created_again_does_not_reuse_uidvalidity() {
    let mut fixture = fixture();
    let mailbox = address("mail@rsalehin24.me");
    let before: HashSet<u32> = fixture
        .store
        .folders(account(&fixture.store))
        .expect("folders")
        .iter()
        .map(|folder| folder.uidvalidity)
        .collect();
    fixture.store.delete_account(&mailbox).expect("delete");
    let again = fixture.store.create_account(&mailbox, NOW).expect("again");
    let after = fixture.store.folders(again).expect("folders");
    assert!(
        after
            .iter()
            .all(|folder| !before.contains(&folder.uidvalidity))
    );
}

#[derive(Debug, Clone)]
enum Step {
    Create(usize),
    Delete(usize),
    Rename(usize, usize),
    Deliver(usize),
}

const NAMES: [&str; 4] = ["a", "b", "a/c", "d"];

fn step() -> impl Strategy<Value = Step> {
    let name = 0..NAMES.len();
    prop_oneof![
        name.clone().prop_map(Step::Create),
        name.clone().prop_map(Step::Delete),
        (name.clone(), name.clone()).prop_map(|(from, to)| Step::Rename(from, to)),
        name.prop_map(Step::Deliver),
    ]
}

/// Applies one step; refusals (missing, taken, inside itself) are part of the exercise.
fn apply(fixture: &mut Fixture, step: &Step) {
    let name = |index: usize| NAMES.get(index).copied().unwrap_or("a");
    match *step {
        Step::Create(index) => drop(create(fixture, name(index))),
        Step::Delete(index) => drop(delete(fixture, name(index))),
        Step::Rename(from, to) => drop(rename(fixture, name(from), name(to))),
        Step::Deliver(index) => {
            if let Some(folder) = named(&fixture.store, name(index)) {
                fixture
                    .store
                    .deliver(folder.id, message(b"x"))
                    .expect("deliver");
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Whatever happens to folders, one UIDVALIDITY never names two folders, UIDNEXT never
    /// goes back, and every recorded message stays readable with no stray files.
    #[test]
    fn uid_invariants_hold_across_folder_changes(steps in prop::collection::vec(step(), 1..24)) {
        let mut fixture = fixture();
        let mut seen: std::collections::HashMap<u32, (FolderId, u32)> = Default::default();
        for step in &steps {
            apply(&mut fixture, step);
            let mut messages = 0;
            for folder in fixture.store.folders(account(&fixture.store)).expect("folders") {
                let known = seen.entry(folder.uidvalidity).or_insert((folder.id, folder.uidnext));
                prop_assert_eq!(known.0, folder.id);
                prop_assert!(folder.uidnext >= known.1);
                known.1 = folder.uidnext;
                for stored in fixture.store.messages(folder.id).expect("messages") {
                    prop_assert!(stored.uid.0 < folder.uidnext);
                    prop_assert!(fixture.store.read(folder.id, stored.uid).is_ok());
                    messages += 1;
                }
            }
            prop_assert_eq!(files_below(&fixture.directory.path().join("mail")), messages);
        }
    }
}
