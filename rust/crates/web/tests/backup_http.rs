//! `GET /api/backups` over HTTP (00-INVENTORY 1.7.6): snapshots and runs in the old shapes.

#![allow(clippy::expect_used)]

mod support;

use mailadmin_store::{BackupRun, SnapshotRow};
use serde_json::{Value, json};
use support::client::Client;
use support::{exchange_with, get};

#[tokio::test]
async fn snapshots_and_runs_are_listed_in_the_old_shapes() {
    let (client, token) = Client::new();
    let anonymous = exchange_with(client.app.clone(), get("/api/backups").as_bytes()).await;
    anonymous.assert_error(401, "authentication_required");
    let codes = client.set_up(&token).await;
    let session = client.sign_in(codes.first().expect("code")).await;
    {
        let mut store = client.store.lock().expect("store");
        let run = BackupRun {
            id: 0,
            kind: "backup".to_owned(),
            snapshot: "001796342400".to_owned(),
            state: "complete".to_owned(),
            created: 1_796_342_400,
            updated: 1_796_342_460,
            error: String::new(),
        };
        let snapshot = SnapshotRow {
            id: "001796342400".to_owned(),
            cutoff: 1_796_342_400,
            observed: 1_796_342_460,
            verified: true,
            files: 3,
            missing: 0,
        };
        store.record_backup(&run, Some(&snapshot)).expect("record");
    }
    let snapshots = client
        .get_in(&session, "/api/backups?page=1&page_size=10")
        .await;
    assert_eq!(snapshots.status, 200, "{}", snapshots.body);
    let snapshots = snapshots.json();
    assert_eq!(snapshots.get("total"), Some(&json!(1)));
    assert_eq!(snapshots.get("busy"), Some(&json!(false)));
    assert_eq!(
        snapshots.pointer("/items/0/verification/verified_at"),
        Some(&json!(1_796_342_460))
    );
    assert_eq!(snapshots.pointer("/observation/error"), Some(&json!("")));
    let runs = client
        .get_in(&session, "/api/backups?kind=operations&page=3&page_size=5")
        .await
        .json();
    assert_eq!(runs.get("page"), Some(&json!(1)));
    assert_eq!(runs.pointer("/items/0/state"), Some(&json!("complete")));
    assert!(runs.pointer("/items/0/id").is_some_and(Value::is_string));
    client
        .get_in(&session, "/api/backups?kind=other")
        .await
        .assert_error(422, "invalid_request");
    client
        .get_in(&session, "/api/backups?page=1&page_size=7")
        .await
        .assert_error(400, "invalid_pagination");
}
