//! Relay settings revisions, delivery tests and their confirmation.

use crate::tests::{NOW, fixture};
use crate::{RelayChange, RelayTest, Store};

const OWNER: &str = "owner@example.org";
const CODES_FROM: &str = "mail@rsalehin24.me";

fn change(username: &str) -> RelayChange<'_> {
    RelayChange {
        host: "smtp-relay.brevo.com",
        port: 587,
        username,
        credential: "sealed-credential",
        api_key: "sealed-key",
    }
}

fn test(store: &mut Store, id: &str, (sender, created): (&str, i64)) -> RelayTest {
    let revision = store.relay().expect("read").expect("saved").revision;
    let test = RelayTest {
        id: id.to_owned(),
        revision,
        sender: sender.to_owned(),
        recipient: OWNER.to_owned(),
        connection_ok: false,
        accepted: false,
        confirmed: false,
        created,
    };
    store.add_relay_test(&test).expect("add");
    test
}

#[test]
fn each_save_is_a_new_revision_and_keeps_secrets_as_given() {
    let mut store = fixture().store;
    assert_eq!(store.relay().expect("read"), None);
    assert_eq!(store.save_relay(&change("first"), NOW).expect("save"), 1);
    assert_eq!(store.save_relay(&change("second"), NOW).expect("save"), 2);
    let saved = store.relay().expect("read").expect("saved");
    assert_eq!(
        (
            saved.username.as_str(),
            saved.credential.as_str(),
            saved.api_key.as_str()
        ),
        ("second", "sealed-credential", "sealed-key")
    );
    assert_eq!((saved.port, saved.revision), (587, 2));
}

#[test]
fn only_an_accepted_test_of_the_current_revision_to_the_owner_confirms() {
    let mut store = fixture().store;
    store.save_relay(&change("a"), NOW).expect("save");
    test(&mut store, "t1", (CODES_FROM, NOW));
    let codes = (OWNER, CODES_FROM);
    // Not accepted yet.
    assert!(!store.confirm_relay_test("t1", codes, NOW).expect("confirm"));
    store
        .finish_relay_test("t1", (true, true), NOW)
        .expect("finish");
    assert!(
        !store
            .confirm_relay_test("t1", ("other@example.org", CODES_FROM), NOW)
            .expect("x")
    );
    assert!(!store.codes_deliverable(CODES_FROM, OWNER).expect("ready"));
    assert!(store.confirm_relay_test("t1", codes, NOW).expect("confirm"));
    assert!(store.codes_deliverable(CODES_FROM, OWNER).expect("ready"));
    assert!(
        !store
            .confirm_relay_test("missing", codes, NOW)
            .expect("confirm")
    );

    // A new save makes the proof stale, and old tests cannot be confirmed any more.
    store.save_relay(&change("b"), NOW).expect("save");
    assert!(!store.codes_deliverable(CODES_FROM, OWNER).expect("ready"));
    assert!(!store.confirm_relay_test("t1", codes, NOW).expect("confirm"));
}

#[test]
fn a_mailbox_test_confirms_its_sender_but_not_emailed_codes() {
    let mut store = fixture().store;
    store.save_relay(&change("a"), NOW).expect("save");
    test(&mut store, "t1", ("box@rsalehin24.me", NOW));
    store
        .finish_relay_test("t1", (true, true), NOW)
        .expect("finish");
    assert!(
        store
            .confirm_relay_test("t1", (OWNER, CODES_FROM), NOW)
            .expect("confirm")
    );
    assert!(!store.codes_deliverable(CODES_FROM, OWNER).expect("ready"));
    let recent = store
        .recent_relay_tests("box@rsalehin24.me", 1, 5)
        .expect("recent");
    assert!(recent.first().expect("test").confirmed);
}

#[test]
fn history_pages_newest_first_and_clamps_the_page() {
    let mut store = fixture().store;
    store.save_relay(&change("a"), NOW).expect("save");
    for index in 0..7 {
        test(&mut store, &format!("t{index}"), (CODES_FROM, NOW + index));
    }
    let first = store.relay_test_page(CODES_FROM, (1, 5)).expect("page");
    assert_eq!((first.total, first.page, first.items.len()), (7, 1, 5));
    assert_eq!(first.items.first().map(|test| test.id.as_str()), Some("t6"));
    let past = store.relay_test_page(CODES_FROM, (9, 5)).expect("page");
    assert_eq!((past.page, past.items.len()), (2, 2));
    let none = store
        .relay_test_page("nobody@rsalehin24.me", (3, 5))
        .expect("page");
    assert_eq!((none.total, none.page, none.items.len()), (0, 1, 0));
}

#[test]
fn emailed_codes_are_off_until_turned_on() {
    let mut store = fixture().store;
    assert!(!store.email_codes_enabled().expect("read"));
    store.set_email_codes(true, NOW).expect("on");
    assert!(store.email_codes_enabled().expect("read"));
    store.set_email_codes(false, NOW).expect("off");
    assert!(!store.email_codes_enabled().expect("read"));
}

#[test]
fn a_confirmed_sender_stays_confirmed_after_newer_tests() {
    let mut store = fixture().store;
    store.save_relay(&change("a"), NOW).expect("save");
    test(&mut store, "first", ("box@rsalehin24.me", NOW));
    store
        .finish_relay_test("first", (true, true), NOW)
        .expect("finish");
    assert!(
        store
            .confirm_relay_test("first", (OWNER, CODES_FROM), NOW)
            .expect("confirm")
    );
    for index in 1..=6 {
        test(
            &mut store,
            &format!("later{index}"),
            ("box@rsalehin24.me", NOW + index),
        );
    }
    assert!(
        store
            .sender_confirmed("box@rsalehin24.me", 1)
            .expect("read")
    );
    assert!(
        !store
            .sender_confirmed("other@rsalehin24.me", 1)
            .expect("read")
    );
    store.save_relay(&change("b"), NOW).expect("save");
    assert!(
        !store
            .sender_confirmed("box@rsalehin24.me", 2)
            .expect("read")
    );
}
