//! Forwarding rules through the dashboard: revisions, listing with queued copies, retry.

use crate::tests::{NOW, address, fixture};
use crate::{Forwarding, NewOutbound, RuleChange, StoreError};

fn save(from: &str, to: &str, enabled: bool) -> RuleChange {
    RuleChange::Save {
        rule: Forwarding {
            address: address(from),
            destination: address(to),
            keep_local: true,
        },
        enabled,
    }
}

#[test]
fn changes_need_the_current_revision_and_raise_it() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    assert_eq!(store.forwarding_revision().expect("read"), 0);
    let first = save("shop@rsalehin24.me", "me@gmail.com", true);
    store.change_forwarding(&first, 0, NOW).expect("save");
    assert_eq!(store.forwarding_revision().expect("read"), 1);
    let stale = store.change_forwarding(&save("shop@rsalehin24.me", "x@gmail.com", true), 0, NOW);
    assert!(matches!(stale, Err(StoreError::RevisionChanged)));
    let off = save("shop@rsalehin24.me", "me@gmail.com", false);
    store.change_forwarding(&off, 1, NOW + 1).expect("disable");
    let rules = store.forwarding_rules().expect("list");
    assert_eq!(rules.len(), 1);
    assert!(!rules.first().expect("rule").enabled);
    assert_eq!(
        store.forwarding_for("shop@rsalehin24.me").expect("find"),
        None
    );
    let remove = RuleChange::Remove("shop@rsalehin24.me".into());
    store.change_forwarding(&remove, 2, NOW).expect("remove");
    assert!(store.forwarding_rules().expect("list").is_empty());
    assert_eq!(store.forwarding_revision().expect("read"), 3);
}

#[test]
fn invalid_rules_change_nothing() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    let looping =
        store.change_forwarding(&save("a@rsalehin24.me", "b@rsalehin24.me", true), 0, NOW);
    assert!(matches!(looping, Err(StoreError::InvalidForwarding)));
    let foreign = store.change_forwarding(&save("a@example.org", "b@gmail.com", true), 0, NOW);
    assert!(matches!(foreign, Err(StoreError::UnknownDomain)));
    assert_eq!(store.forwarding_revision().expect("read"), 0);
}

#[test]
fn the_listing_counts_queued_copies_and_retry_makes_them_due() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    let rule = save("shop@rsalehin24.me", "me@gmail.com", true);
    store.change_forwarding(&rule, 0, NOW).expect("save");
    let (shop, me) = (address("shop@rsalehin24.me"), address("me@gmail.com"));
    let copy = NewOutbound {
        bytes: b"Subject: x\r\n\r\nbody\r\n",
        sender: Some(&shop),
        recipients: std::slice::from_ref(&me),
    };
    store.enqueue_forward(copy, NOW).expect("enqueue");
    let listed = store.forwarding_rules().expect("list");
    let first = listed.first().expect("rule");
    assert_eq!((first.pending, first.attention), (1, 0));
    assert!(
        store
            .retry_forwards("shop@rsalehin24.me", NOW + 5)
            .expect("retry")
    );
    assert_eq!(store.due_outbound(NOW + 5, 10).expect("due").rows.len(), 1);
    assert!(
        !store
            .retry_forwards("none@rsalehin24.me", NOW)
            .expect("retry")
    );
}

// Regression tests from the 2026-12-03 forwarding break-test.

fn queue_copy(store: &mut crate::Store, forward: bool) {
    let (shop, me) = (address("shop@rsalehin24.me"), address("me@gmail.com"));
    let copy = NewOutbound {
        bytes: b"Subject: x\r\n\r\nbody\r\n",
        sender: Some(&shop),
        recipients: std::slice::from_ref(&me),
    };
    if forward {
        store.enqueue_forward(copy, NOW).expect("forward");
    } else {
        store.enqueue(copy, NOW).expect("own mail");
    }
}

#[test]
fn the_users_own_mail_is_not_counted_retried_or_cancelled_as_a_forward() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    store
        .change_forwarding(&save("shop@rsalehin24.me", "me@gmail.com", true), 0, NOW)
        .expect("save");
    queue_copy(store, false);
    let listed = store.forwarding_rules().expect("list");
    assert_eq!(listed.first().expect("rule").pending, 0);
    store
        .change_forwarding(&RuleChange::Remove("shop@rsalehin24.me".into()), 1, NOW)
        .expect("remove");
    assert_eq!(store.due_outbound(NOW, 10).expect("due").rows.len(), 1);
}

#[test]
fn disabling_redirecting_or_removing_takes_queued_copies_back() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    let changes = [
        save("shop@rsalehin24.me", "me@gmail.com", false),
        save("shop@rsalehin24.me", "new@gmail.com", true),
        RuleChange::Remove("shop@rsalehin24.me".into()),
    ];
    for (index, change) in changes.iter().enumerate() {
        let revision = store.forwarding_revision().expect("revision");
        store
            .change_forwarding(
                &save("shop@rsalehin24.me", "me@gmail.com", true),
                revision,
                NOW,
            )
            .expect("rule");
        queue_copy(store, true);
        assert_eq!(
            store.due_outbound(NOW, 10).expect("due").rows.len(),
            1,
            "{index}"
        );
        store
            .change_forwarding(change, revision + 1, NOW)
            .expect("change");
        assert!(
            store.due_outbound(NOW, 10).expect("due").rows.is_empty(),
            "{index}"
        );
    }
}

#[test]
fn an_unchanged_save_keeps_queued_copies() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    let rule = save("shop@rsalehin24.me", "me@gmail.com", true);
    store.change_forwarding(&rule, 0, NOW).expect("save");
    queue_copy(store, true);
    store.change_forwarding(&rule, 1, NOW).expect("same again");
    assert_eq!(store.due_outbound(NOW, 10).expect("due").rows.len(), 1);
}

#[test]
fn deleting_a_mailbox_removes_its_rule_and_queued_copies() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    let shop = address("shop@rsalehin24.me");
    store.create_account(&shop, NOW).expect("account");
    store
        .change_forwarding(&save("shop@rsalehin24.me", "me@gmail.com", true), 0, NOW)
        .expect("save");
    queue_copy(store, true);
    store.delete_account(&shop).expect("delete");
    assert_eq!(
        store.forwarding_for("shop@rsalehin24.me").expect("find"),
        None
    );
    assert!(store.forwarding_rules().expect("list").is_empty());
    assert!(store.due_outbound(NOW, 10).expect("due").rows.is_empty());
    store.create_account(&shop, NOW).expect("again");
    assert_eq!(
        store.forwarding_for("shop@rsalehin24.me").expect("find"),
        None
    );
}
