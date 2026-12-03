//! Host routes and alerts (7.9, D-204): `/api/telemetry` and `/api/diagnostics` keep the old
//! shapes, and a monitor round mails changed conditions through the saved relay.

#![allow(clippy::expect_used)]

mod support;

use std::sync::Arc;

use mailadmin_store::Event;
use serde_json::{Value, json};
use support::client::{Client, Session};
use support::relay_support::{Script, relay_serving};
use support::{exchange_with, get};

const NOW: i64 = 1_800_000_000;

async fn signed_in(client: &Client, token: &str) -> Session {
    let codes = client.set_up(token).await;
    client.sign_in(codes.first().expect("code")).await
}

fn at<'a>(value: &'a Value, pointer: &str) -> &'a Value {
    value.pointer(pointer).unwrap_or(&Value::Null)
}

fn fail_sign_ins(client: &Client, count: usize) {
    let mut store = client.store.lock().expect("store");
    for _ in 0..count {
        store
            .note_event(Event::SignInFailure, NOW - 60)
            .expect("event");
    }
}

#[tokio::test]
async fn telemetry_and_diagnostics_keep_the_old_shapes() {
    let (client, token) = Client::new();
    for path in ["/api/telemetry", "/api/diagnostics"] {
        let anonymous = exchange_with(client.app.clone(), get(path).as_bytes()).await;
        anonymous.assert_error(401, "authentication_required");
    }
    let session = signed_in(&client, &token).await;

    let telemetry = client.get_in(&session, "/api/telemetry").await;
    assert_eq!(telemetry.status, 200, "{}", telemetry.body);
    let telemetry = telemetry.json();
    assert_eq!(at(&telemetry, "/protocol"), &json!(1));
    assert_eq!(at(&telemetry, "/summary/scope"), &json!("host"));
    assert!(at(&telemetry, "/summary/disk_total_bytes").as_u64() > Some(0));
    assert!(at(&telemetry, "/summary/memory_total_bytes").as_u64() > Some(0));
    assert!(at(&telemetry, "/summary/cpu_logical_count").as_u64() > Some(0));
    assert_eq!(
        at(&telemetry, "/summary/thresholds/inode_free_minimum"),
        &json!(10_000)
    );
    assert!(
        at(
            &telemetry,
            "/summary/certificates/consumers/maddy/served_expiry"
        )
        .is_i64()
    );
    assert_eq!(
        at(&telemetry, "/summary/external_monitoring/reason"),
        &json!("not_configured")
    );
    assert_eq!(
        at(&telemetry, "/summary/monitoring/state"),
        &json!("unknown")
    );

    let diagnostics = client.get_in(&session, "/api/diagnostics").await;
    assert_eq!(diagnostics.status, 200, "{}", diagnostics.body);
    let diagnostics = diagnostics.json();
    assert_eq!(at(&diagnostics, "/host/maddy/state"), &json!("available"));
    assert_eq!(at(&diagnostics, "/host/maddy/storage_count"), &json!(0));
    assert_eq!(at(&diagnostics, "/host/unresolved"), &json!([]));
    assert_eq!(at(&diagnostics, "/host/summary/scope"), &json!("host"));
    assert_eq!(at(&diagnostics, "/dns_mx/state"), &json!("unknown"));
    assert_eq!(
        at(&diagnostics, "/dns_mx/configured_mode"),
        &json!("direct")
    );
    assert_eq!(at(&diagnostics, "/relay/state"), &json!("not_configured"));
    assert_eq!(
        at(&diagnostics, "/capabilities"),
        &json!({ "permanent_deletion": false, "email_otp": false })
    );
}

#[tokio::test]
async fn without_a_relay_alerts_wait_with_backoff() {
    let (client, token) = Client::new();
    let session = signed_in(&client, &token).await;
    fail_sign_ins(&client, 20);
    client.monitor.round(NOW).await;

    {
        let store = client.store.lock().expect("store");
        assert_eq!(
            store.alert_condition("sign_in_failures").expect("read"),
            Some(("repeated".to_owned(), NOW))
        );
        assert!(store.due_alerts(NOW + 29, 50).expect("due").is_empty());
        let waiting = store.due_alerts(NOW + 30, 50).expect("due");
        assert!(
            waiting
                .iter()
                .any(|alert| alert.event.name == "sign_in_failures" && alert.attempts == 1)
        );
    }

    let monitoring = client.get_in(&session, "/api/telemetry").await.json();
    // The checks ran; what they found went out as alerts (break-test, D-209).
    assert_eq!(
        at(&monitoring, "/summary/monitoring/outcome"),
        &json!("checks_completed")
    );
}

#[tokio::test]
async fn changed_conditions_are_mailed_through_the_saved_relay_once() {
    // The test certificate expires within a day, so both certificate alerts fire as well;
    // the disk alert depends on the machine, so the relay takes one more connection.
    let fake = relay_serving(Script::default(), "localhost", 4).await;
    let (client, _token) = Client::trusting(Arc::clone(&fake.settings.tls));
    support::point_at(&client, &fake);
    fail_sign_ins(&client, 20);
    client.monitor.round(NOW).await;

    {
        let store = client.store.lock().expect("store");
        assert!(store.due_alerts(NOW + 7200, 50).expect("due").is_empty());
        assert_eq!(
            store.alert_condition("external_tls_993").expect("read"),
            Some(("critical_7_days".to_owned(), NOW))
        );
    }
    // The same conditions again queue nothing.
    client.monitor.round(NOW + 1).await;
    let store = client.store.lock().expect("store");
    assert!(store.due_alerts(NOW + 7200, 50).expect("due").is_empty());
    assert_eq!(
        store.alert_condition("sign_in_failures").expect("read"),
        Some(("repeated".to_owned(), NOW + 1))
    );
}
