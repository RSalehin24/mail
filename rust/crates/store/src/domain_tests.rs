//! Domains: adding, the guards on removal, check results.

use crate::tests::{NOW, address, fixture};
use crate::{Forwarding, StoreError};

#[test]
fn a_subdomain_is_added_pending_and_listed_after_the_primary() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    store.add_domain("library.rsalehin24.me", NOW).expect("add");
    assert!(matches!(
        store.add_domain("library.rsalehin24.me", NOW),
        Err(StoreError::DomainExists)
    ));
    let listed = store.domains().expect("list");
    let names: Vec<&str> = listed.iter().map(|domain| domain.name.as_str()).collect();
    assert_eq!(names, ["rsalehin24.me", "library.rsalehin24.me"]);
    let primary = listed.first().expect("primary");
    assert!(primary.primary && primary.state == "active" && primary.mailboxes == 1);
    let library = store
        .domain("library.rsalehin24.me")
        .expect("read")
        .expect("domain");
    assert_eq!(
        (library.state.as_str(), library.checked_at),
        ("pending", None)
    );
    store
        .record_domain_checks("library.rsalehin24.me", ("active", "{}"), NOW + 1)
        .expect("checks");
    let library = store
        .domain("library.rsalehin24.me")
        .expect("read")
        .expect("domain");
    assert_eq!(library.state, "active");
    assert_eq!(library.checked_at, Some(NOW + 1));
}

#[test]
fn the_primary_and_domains_in_use_cannot_be_removed() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    assert!(matches!(
        store.remove_domain("rsalehin24.me", NOW),
        Err(StoreError::DomainPrimary)
    ));
    assert!(matches!(
        store.remove_domain("none.rsalehin24.me", NOW),
        Err(StoreError::NotFound)
    ));
    store.add_domain("library.rsalehin24.me", NOW).expect("add");
    let boxed = address("books@library.rsalehin24.me");
    store.create_account(&boxed, NOW).expect("account");
    assert!(matches!(
        store.remove_domain("library.rsalehin24.me", NOW),
        Err(StoreError::DomainInUse)
    ));
    store.delete_account(&boxed).expect("delete");
    let rule = Forwarding {
        address: address("shop@library.rsalehin24.me"),
        destination: address("me@gmail.com"),
        keep_local: false,
    };
    store.set_forwarding(&rule, NOW).expect("rule");
    assert!(matches!(
        store.remove_domain("library.rsalehin24.me", NOW),
        Err(StoreError::DomainInUse)
    ));
    // A rule on the primary does not count for a subdomain, nor the reverse.
    assert_eq!(
        store
            .domain("rsalehin24.me")
            .expect("read")
            .expect("primary")
            .rules,
        0
    );
}

#[test]
fn an_unused_subdomain_is_removed() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    store.add_domain("cloud.rsalehin24.me", NOW).expect("add");
    store
        .remove_domain("cloud.rsalehin24.me", NOW)
        .expect("remove");
    assert_eq!(store.domain("cloud.rsalehin24.me").expect("read"), None);
}
