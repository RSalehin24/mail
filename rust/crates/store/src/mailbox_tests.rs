//! Mailboxes the dashboard creates: one transaction each, at most once per request id.

use mailadmin_core::Secret;

use crate::tests::{NOW, address, fixture};
use crate::{NewMailbox, Operation, Outcome, StoreError};

const FIRST: &str = "00000000-0000-4000-8000-000000000001";
const SECOND: &str = "00000000-0000-4000-8000-000000000002";

fn hash(text: &str) -> Secret<String> {
    Secret::new(text.to_owned())
}

#[test]
fn a_new_mailbox_has_folders_password_and_notes_and_a_repeat_changes_nothing() {
    let mut store = fixture().store;
    let new = address("new@rsalehin24.me");
    let operation = Operation {
        request_id: FIRST,
        address: &new,
        now: NOW + 5,
    };
    let password = hash("hash-1");
    let mailbox = NewMailbox {
        password_hash: &password,
        display_name: "New",
        notes: "for tests",
    };
    assert_eq!(
        store.create_mailbox(&operation, &mailbox).expect("store"),
        Outcome::Done
    );
    let account = store.find_account(&new).expect("find").expect("account");
    assert_eq!(store.folders(account).expect("folders").len(), 6);
    assert_eq!(
        store.password_hash(&new).expect("hash").as_deref(),
        Some("hash-1")
    );
    let other = hash("hash-2");
    let again = NewMailbox {
        password_hash: &other,
        ..mailbox.clone()
    };
    assert_eq!(
        store.create_mailbox(&operation, &again).expect("store"),
        Outcome::Repeated
    );
    assert_eq!(
        store.password_hash(&new).expect("hash").as_deref(),
        Some("hash-1")
    );

    let listed = store.mailboxes().expect("list");
    let first = listed.first().expect("newest");
    assert_eq!(
        (
            first.address.as_str(),
            first.display_name.as_str(),
            first.notes.as_str()
        ),
        ("new@rsalehin24.me", "New", "for tests")
    );
    assert!(first.has_password);
    assert_eq!(listed.len(), 2);
    assert!(!listed.get(1).expect("fixture account").has_password);
}

#[test]
fn a_request_id_serves_one_action_on_one_mailbox() {
    let mut store = fixture().store;
    let (one, two) = (address("one@rsalehin24.me"), address("two@rsalehin24.me"));
    let password = hash("h");
    let mailbox = NewMailbox {
        password_hash: &password,
        display_name: "",
        notes: "",
    };
    let create = |address| Operation {
        request_id: FIRST,
        address,
        now: NOW,
    };
    store
        .create_mailbox(&create(&one), &mailbox)
        .expect("create");
    assert!(matches!(
        store.create_mailbox(&create(&two), &mailbox),
        Err(StoreError::RequestConflict)
    ));
    assert!(matches!(
        store.reset_mailbox_password(&create(&one), &password),
        Err(StoreError::RequestConflict)
    ));
    assert!(store.find_account(&two).expect("find").is_none());
}

#[test]
fn existing_unknown_and_missing_mailboxes_are_refused() {
    let mut store = fixture().store;
    let password = hash("h");
    let mailbox = NewMailbox {
        password_hash: &password,
        display_name: "",
        notes: "",
    };
    let taken = address("mail@rsalehin24.me");
    let operation = Operation {
        request_id: FIRST,
        address: &taken,
        now: NOW,
    };
    assert!(matches!(
        store.create_mailbox(&operation, &mailbox),
        Err(StoreError::AccountExists)
    ));
    let elsewhere = address("x@example.org");
    let operation = Operation {
        request_id: SECOND,
        address: &elsewhere,
        now: NOW,
    };
    assert!(matches!(
        store.create_mailbox(&operation, &mailbox),
        Err(StoreError::UnknownDomain)
    ));
    // Refused requests leave no record, so the same id can be used again.
    let missing = address("missing@rsalehin24.me");
    let reset = Operation {
        request_id: SECOND,
        address: &missing,
        now: NOW,
    };
    assert!(matches!(
        store.reset_mailbox_password(&reset, &password),
        Err(StoreError::NotFound)
    ));
    assert!(matches!(
        store.set_mailbox_details(&missing, ("a", "b"), NOW),
        Err(StoreError::NotFound)
    ));
}

#[test]
fn password_and_details_change_in_place() {
    let mut store = fixture().store;
    let mail = address("mail@rsalehin24.me");
    let operation = Operation {
        request_id: FIRST,
        address: &mail,
        now: NOW + 9,
    };
    assert_eq!(
        store
            .reset_mailbox_password(&operation, &hash("new"))
            .expect("store"),
        Outcome::Done
    );
    assert_eq!(
        store
            .reset_mailbox_password(&operation, &hash("newer"))
            .expect("store"),
        Outcome::Repeated
    );
    assert_eq!(
        store.password_hash(&mail).expect("hash").as_deref(),
        Some("new")
    );
    store
        .set_mailbox_details(&mail, ("Main", "the first"), NOW + 10)
        .expect("details");
    let mailbox = store.mailbox(&mail).expect("read").expect("mailbox");
    assert_eq!(
        (
            mailbox.display_name.as_str(),
            mailbox.notes.as_str(),
            mailbox.updated
        ),
        ("Main", "the first", NOW + 10)
    );
}
