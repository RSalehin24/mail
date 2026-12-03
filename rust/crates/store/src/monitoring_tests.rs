//! Monitor events, alert conditions and the alert outbox.

use crate::tests::{NOW, fixture};
use crate::{AlertEvent, Event, StoreError};

fn event(name: &str, condition: &str, at: i64) -> AlertEvent {
    AlertEvent {
        id: format!("{name}-{condition}-{at}"),
        name: name.to_owned(),
        condition: condition.to_owned(),
        observed_at: at,
    }
}

#[test]
fn events_are_counted_per_kind_and_old_ones_go_with_each_new_one() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    for at in [NOW - 4000, NOW - 10, NOW] {
        store.note_event(Event::SignInFailure, at).expect("note");
    }
    store.note_event(Event::RelayRefusal, NOW).expect("note");
    assert_eq!(
        store
            .events_since(Event::SignInFailure, NOW - 3600)
            .expect("count"),
        2
    );
    assert_eq!(
        store.events_since(Event::RelayRefusal, NOW).expect("count"),
        1
    );
    // The event at NOW - 4000 went when the one at NOW came.
    assert_eq!(
        store.events_since(Event::SignInFailure, 0).expect("count"),
        2
    );
}

#[test]
fn a_mail_is_queued_only_when_the_condition_changes() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    // A healthy first look sends nothing; an unhealthy one does.
    assert!(
        !store
            .record_condition(&event("host_capacity", "recovered", NOW), true)
            .expect("first")
    );
    assert!(
        store
            .record_condition(&event("backup", "failed_or_missed", NOW), false)
            .expect("first")
    );
    assert!(
        !store
            .record_condition(&event("backup", "failed_or_missed", NOW + 1), false)
            .expect("same")
    );
    assert!(
        store
            .record_condition(&event("backup", "recovered", NOW + 2), true)
            .expect("changed")
    );
    assert_eq!(
        store.alert_condition("backup").expect("read"),
        Some(("recovered".to_owned(), NOW + 2))
    );
    let due = store.due_alerts(NOW + 2, 10).expect("due");
    let conditions: Vec<&str> = due
        .iter()
        .map(|alert| alert.event.condition.as_str())
        .collect();
    assert_eq!(conditions, ["failed_or_missed", "recovered"]);
}

#[test]
fn a_failed_mail_waits_and_a_delivered_one_goes() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    let low = event("host_capacity", "low", NOW);
    store.record_condition(&low, false).expect("record");
    store.alert_postponed(&low.id, NOW + 30).expect("postpone");
    assert!(store.due_alerts(NOW + 29, 10).expect("due").is_empty());
    let due = store.due_alerts(NOW + 30, 10).expect("due");
    assert_eq!(due.first().map(|alert| alert.attempts), Some(1));
    store.alert_delivered(&low.id).expect("delivered");
    assert!(store.due_alerts(NOW + 30, 10).expect("due").is_empty());
}

#[test]
fn a_full_outbox_refuses_and_keeps_the_old_condition() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    for index in 0..256 {
        let flapping = if index % 2 == 0 { "low" } else { "recovered" };
        store
            .record_condition(&event("host_capacity", flapping, NOW + index), false)
            .expect("record");
    }
    let next = event("host_capacity", "low", NOW + 300);
    assert!(matches!(
        store.record_condition(&next, false),
        Err(StoreError::AlertOutboxFull)
    ));
    assert_eq!(
        store.alert_condition("host_capacity").expect("read"),
        Some(("recovered".to_owned(), NOW + 255))
    );
}

#[test]
fn queue_health_counts_waiting_recipients() {
    let fixture = fixture();
    let health = fixture.store.queue_health().expect("health");
    assert_eq!((health.waiting, health.oldest), (0, None));
}
