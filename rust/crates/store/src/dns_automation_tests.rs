//! Automatic DNS (7.15): the saved zone, the created records and the setup state.

use crate::tests::{NOW, fixture};
use crate::{CreatedRecord, DomainSetup, StoreError};

const LIBRARY: &str = "library.rsalehin24.me";

fn record(id: &str) -> CreatedRecord {
    CreatedRecord {
        domain: LIBRARY.to_owned(),
        record_id: id.to_owned(),
        kind: "MX".to_owned(),
        name: LIBRARY.to_owned(),
        content: "mail.rsalehin24.me".to_owned(),
    }
}

#[test]
fn the_zone_is_saved_with_a_rising_revision() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    assert_eq!(store.dns_provider().expect("read"), None);
    assert_eq!(
        store
            .save_dns_provider(("zone-a", "sealed-a"), NOW)
            .expect("save"),
        1
    );
    assert_eq!(
        store
            .save_dns_provider(("zone-b", "sealed-b"), NOW)
            .expect("save"),
        2
    );
    let saved = store.dns_provider().expect("read").expect("saved");
    assert_eq!(
        (saved.zone_id.as_str(), saved.token.as_str(), saved.revision),
        ("zone-b", "sealed-b", 2)
    );
}

#[test]
fn created_records_are_listed_forgotten_and_cleared_with_their_domain() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    store.add_domain(LIBRARY, NOW).expect("add");
    store.add_created_record(&record("one")).expect("one");
    store.add_created_record(&record("two")).expect("two");
    store
        .add_created_record(&record("two"))
        .expect("a repeat is ignored");
    let ids = |store: &crate::Store| -> Vec<String> {
        store
            .created_records(LIBRARY)
            .expect("list")
            .into_iter()
            .map(|record| record.record_id)
            .collect()
    };
    assert_eq!(ids(store), ["one", "two"]);
    store.forget_created_record(LIBRARY, "one").expect("forget");
    assert_eq!(ids(store), ["two"]);
    store.remove_domain(LIBRARY, NOW).expect("remove");
    assert!(
        ids(store).is_empty(),
        "removing the domain forgets its records"
    );
}

#[test]
fn the_setup_state_is_shown_on_the_domain() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    store.add_domain(LIBRARY, NOW).expect("add");
    let read = |store: &crate::Store| {
        let domain = store.domain(LIBRARY).expect("read").expect("domain");
        (domain.setup, domain.setup_error)
    };
    assert_eq!(read(store), ("manual".to_owned(), String::new()));
    store
        .set_domain_setup(LIBRARY, (DomainSetup::Failed, "Cloudflare refused"))
        .expect("set");
    assert_eq!(
        read(store),
        ("failed".to_owned(), "Cloudflare refused".to_owned())
    );
    assert!(matches!(
        store.set_domain_setup("missing.rsalehin24.me", (DomainSetup::Done, "")),
        Err(StoreError::NotFound)
    ));
}
