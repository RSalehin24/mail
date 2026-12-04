//! Deleted mailboxes over HTTP (00-INVENTORY 1.7, 7.10): the policy, deletion into a sealed
//! archive, the deleted list, and the restore the `restore-mailbox` command runs (D-210).

#![allow(clippy::expect_used)]

mod support;

use mailadmin_core::Address;
use mailadmin_store::Flags;
use mailadmin_web::recovery::archive_purpose;
use serde_json::{Value, json};
use support::client::{Client, PASSWORD, Session, text};
use support::{OWNER, exchange_with, get};

const MAILBOX: &str = "books@rsalehin24.me";
const FIRST: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const SECOND: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";

/// Signed in and re-authenticated (recovery codes 1 and 2), with one mailbox holding mail.
async fn ready() -> (Client, Session) {
    let (client, token) = Client::new();
    let codes = client.set_up(&token).await;
    let session = client.sign_in(codes.first().expect("code")).await;
    let owner = json!({ "email": OWNER, "password": PASSWORD });
    let reply = client
        .post_in(&session, "/api/security/reauth", owner)
        .await;
    let challenge = text(&reply.json(), "challenge");
    let factor = json!({ "challenge": challenge, "factor": "recovery", "code": codes.get(1) });
    let verified = client
        .post_in(&session, "/api/security/reauth/verify", factor)
        .await;
    assert_eq!(verified.status, 200, "{}", verified.body);
    let create = json!({ "request_id": "16fd2706-8baf-433b-82eb-8c7fada847da",
        "email": MAILBOX, "password": "a mailbox password!", "display_name": "Books" });
    let created = client
        .post_in(&session, "/api/accounts/create", create)
        .await;
    assert_eq!(created.status, 200, "{}", created.body);
    let mut store = client.store.lock().expect("store");
    let address = Address::parse(MAILBOX).expect("address");
    let account = store
        .find_account(&address)
        .expect("find")
        .expect("account");
    let inbox = store
        .folder_id(account, "INBOX")
        .expect("read")
        .expect("inbox");
    let message = mailadmin_store::NewMessage {
        bytes: b"Subject: kept\r\n\r\nbody\r\n",
        internal_date: 1_764_000_000,
        flags: Flags::SEEN,
    };
    store.deliver(inbox, message).expect("deliver");
    drop(store);
    (client, session)
}

fn delete_body(request_id: &str, retention: &str, revision: i64) -> Value {
    json!({ "request_id": request_id, "email": MAILBOX, "confirmation": MAILBOX,
            "acknowledged": true, "retention": retention, "policy_revision": revision })
}

#[tokio::test]
async fn a_mailbox_is_deleted_into_an_archive_and_restored() {
    let (client, session) = ready().await;
    let deleted = client
        .post_in(
            &session,
            "/api/recovery/delete",
            delete_body(FIRST, "7_days", 1),
        )
        .await;
    assert_eq!(deleted.status, 200, "{}", deleted.body);
    assert_eq!(deleted.json().get("state"), Some(&json!("complete")));
    let again = client
        .post_in(
            &session,
            "/api/recovery/delete",
            delete_body(FIRST, "7_days", 1),
        )
        .await;
    assert_eq!(again.status, 200, "{}", again.body);
    // A repeat asking for another retention did not happen as asked (7.14, the old rule).
    for retention in ["forever", "30_days"] {
        client
            .post_in(
                &session,
                "/api/recovery/delete",
                delete_body(FIRST, retention, 1),
            )
            .await
            .assert_error(409, "request_id_conflict");
    }
    let gone = client
        .get_in(&session, &format!("/api/accounts/{MAILBOX}"))
        .await;
    gone.assert_error(404, "account_not_found");

    let listed = client
        .get_in(&session, "/api/recovery/mailboxes?page=1&page_size=10")
        .await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    let listed = listed.json();
    assert_eq!(listed.get("total"), Some(&json!(1)));
    let record = listed.pointer("/mailboxes/0").cloned().expect("record");
    assert_eq!(text(&record, "id"), FIRST);
    assert_eq!(text(&record, "display_name"), "Books");
    assert_eq!(record.get("recovery_available"), Some(&json!(true)));
    assert!(record.get("deadline").and_then(Value::as_i64).is_some());

    // What `mailadmin restore-mailbox DATA_DIR ID` does.
    {
        let mut store = client.store.lock().expect("store");
        let now = record
            .get("deleted_at")
            .and_then(Value::as_i64)
            .expect("time")
            + 1;
        let (_, sealed) = store.recovery_archive(FIRST, now).expect("archive");
        assert!(!sealed.windows(4).any(|window| window == b"kept"));
        assert!(
            client
                .keys
                .open_bytes(&sealed, &archive_purpose(SECOND))
                .is_err()
        );
        let plain = client
            .keys
            .open_bytes(&sealed, &archive_purpose(FIRST))
            .expect("open");
        let restored = store.restore_mailbox(FIRST, &plain, now).expect("restore");
        assert_eq!(restored.as_str(), MAILBOX);
    }
    let back = client
        .get_in(&session, &format!("/api/accounts/{MAILBOX}"))
        .await;
    assert_eq!(back.status, 200, "{}", back.body);
    let listed = client
        .get_in(&session, "/api/recovery/mailboxes?page=1&page_size=10")
        .await
        .json();
    assert_eq!(
        listed.pointer("/mailboxes/0/state"),
        Some(&json!("restored"))
    );
}

#[tokio::test]
async fn the_policy_and_the_request_decide_what_may_be_deleted() {
    let (client, session) = ready().await;
    let refused = |body: Value| {
        let client = &client;
        let session = &session;
        async move { client.post_in(session, "/api/recovery/delete", body).await }
    };
    let mut unconfirmed = delete_body(FIRST, "7_days", 1);
    unconfirmed["confirmation"] = json!("other@rsalehin24.me");
    refused(unconfirmed)
        .await
        .assert_error(400, "deletion_confirmation_required");
    refused(delete_body(FIRST, "1_day", 1))
        .await
        .assert_error(400, "invalid_retention");
    refused(delete_body(FIRST, "none", 1))
        .await
        .assert_error(403, "permanent_deletion_disabled");
    refused(delete_body(FIRST, "7_days", 2))
        .await
        .assert_error(409, "recovery_policy_changed");

    let policy = client.get_in(&session, "/api/recovery/policy").await.json();
    assert_eq!(policy.pointer("/policy/revision"), Some(&json!(1)));
    assert_eq!(
        policy.pointer("/policy/default_retention"),
        Some(&json!("7_days"))
    );
    let mut next = policy.get("policy").cloned().expect("policy");
    next["protected"] = json!({ MAILBOX: "library notices" });
    let unacknowledged = client
        .send_in(
            &session,
            ("PUT", "/api/recovery/policy"),
            json!({ "policy": next }),
        )
        .await;
    unacknowledged.assert_error(400, "policy_acknowledgment_required");
    let saved = client
        .send_in(
            &session,
            ("PUT", "/api/recovery/policy"),
            json!({ "policy": next, "acknowledged": true }),
        )
        .await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    assert_eq!(saved.json().pointer("/policy/revision"), Some(&json!(2)));
    let stale = client
        .send_in(
            &session,
            ("PUT", "/api/recovery/policy"),
            json!({ "policy": next, "acknowledged": true }),
        )
        .await;
    stale.assert_error(409, "recovery_policy_changed");
    let outer = client
        .send_in(
            &session,
            ("PUT", "/api/recovery/policy"),
            json!({ "policy": next, "acknowledged": true, "extra": 1 }),
        )
        .await;
    outer.assert_error(400, "recovery_policy_invalid");
    // Old order: a stale revision beats retention none (permanent).
    refused(delete_body(SECOND, "none", 1))
        .await
        .assert_error(409, "recovery_policy_changed");
    let mut extra = next.clone();
    extra["revision"] = json!(2);
    extra["unknown"] = json!(1);
    let invalid = client
        .send_in(
            &session,
            ("PUT", "/api/recovery/policy"),
            json!({ "policy": extra, "acknowledged": true }),
        )
        .await;
    invalid.assert_error(400, "recovery_policy_invalid");
    refused(delete_body(SECOND, "7_days", 2))
        .await
        .assert_error(403, "protected_recipient");

    client
        .get_in(&session, "/api/recovery/mailboxes?page=0&page_size=10")
        .await
        .assert_error(400, "invalid_pagination");
    client
        .get_in(&session, "/api/recovery/mailboxes?page=1&page_size=7")
        .await
        .assert_error(400, "invalid_pagination");
    let anonymous = exchange_with(client.app.clone(), get("/api/recovery/policy").as_bytes()).await;
    anonymous.assert_error(401, "authentication_required");
}
