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
    store.enqueue(copy, NOW).expect("enqueue");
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
