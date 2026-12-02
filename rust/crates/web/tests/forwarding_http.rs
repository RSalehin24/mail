//! Forwarding routes over HTTP (01-FRONTEND section 2.2, D-200): native rules with revisions,
//! in the listing shape the UI reads.

#![allow(clippy::expect_used)]

mod support;

use serde_json::{Value, json};
use support::client::{Client, PASSWORD, Session, text};
use support::{OWNER, exchange_with, get};

async fn confirmed() -> (Client, Session) {
    let (client, token) = Client::new();
    let codes = client.set_up(&token).await;
    let session = client.sign_in(codes.first().expect("code")).await;
    let owner = json!({ "email": OWNER, "password": PASSWORD });
    let reply = client
        .post_in(&session, "/api/security/confirm", owner)
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let create = json!({
        "request_id": "0f8fad5b-d9cb-469f-a165-70867728950e",
        "email": "shop@rsalehin24.me", "password": "a mailbox password!",
    });
    assert_eq!(
        client
            .post_in(&session, "/api/accounts/create", create)
            .await
            .status,
        200
    );
    (client, session)
}

async fn put(client: &Client, session: &Session, body: Value) -> support::Reply {
    let headers = format!(
        "Cookie: {}\r\nX-CSRF-Token: {}\r\n",
        session.cookie, session.csrf
    );
    client.send("PUT", "/api/forwarding", &headers, &body).await
}

fn rule(listing: &Value) -> Value {
    listing
        .get("rules")
        .and_then(|rules| rules.get(0))
        .cloned()
        .expect("a rule")
}

#[tokio::test]
async fn a_rule_is_saved_listed_disabled_and_removed_by_revision() {
    let (client, session) = confirmed().await;
    let empty = client.get_in(&session, "/api/forwarding").await;
    assert_eq!(empty.json().get("revision"), Some(&json!(0)));
    let connection = empty.json().get("connection").cloned().expect("connection");
    assert_eq!(text(&connection, "state"), "connected");
    assert_eq!(
        connection.get("connected_mailboxes"),
        Some(&json!(["shop@rsalehin24.me"]))
    );

    let save = json!({ "email": "shop@rsalehin24.me", "destination": "me@gmail.com",
                       "enabled": true, "revision": 0 });
    let saved = put(&client, &session, save.clone()).await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    assert_eq!(saved.json().get("revision"), Some(&json!(1)));
    let first = rule(&saved.json());
    assert_eq!(text(&first, "destination"), "me@gmail.com");
    assert_eq!(first.get("synchronized"), Some(&json!(true)));
    assert_eq!(first.get("pending"), Some(&json!(0)));
    put(&client, &session, save)
        .await
        .assert_error(409, "forwarding_settings_changed");

    let off = json!({ "email": "shop@rsalehin24.me", "destination": "me@gmail.com",
                      "enabled": false, "revision": 1 });
    let disabled = put(&client, &session, off).await;
    assert_eq!(rule(&disabled.json()).get("enabled"), Some(&json!(false)));
    let retry = json!({ "email": "shop@rsalehin24.me", "acknowledged": true });
    let reply = client
        .post_in(&session, "/api/forwarding/retry", retry)
        .await;
    reply.assert_error(409, "forwarding_rule_disabled");

    let remove = json!({ "email": "shop@rsalehin24.me", "revision": 2 });
    let removed = client
        .post_in(&session, "/api/forwarding/remove", remove)
        .await;
    assert_eq!(removed.json().get("rules"), Some(&json!([])));
    let verify = json!({ "email": "shop@rsalehin24.me" });
    let reply = client
        .post_in(&session, "/api/forwarding/verify", verify.clone())
        .await;
    reply.assert_error(404, "forwarding_rule_missing");
    let local = client
        .post_in(&session, "/api/forwarding/verify-local", verify)
        .await;
    assert_eq!(local.status, 200, "{}", local.body);
}

#[tokio::test]
async fn bad_rules_are_refused_with_the_old_codes() {
    let (client, session) = confirmed().await;
    let base = |email: &str, destination: &str| json!({ "email": email, "destination": destination, "enabled": true, "revision": 0 });
    let cases = [
        (
            base("shop@rsalehin24.me", "me@rsalehin24.me"),
            400,
            "forwarding_requires_external_destination",
        ),
        (
            base("shop@rsalehin24.me", "me@sub.delivery.rsalehin24.me"),
            400,
            "forwarding_requires_external_destination",
        ),
        (
            base("shop@rsalehin24.me", "not an address"),
            400,
            "invalid_forwarding_destination",
        ),
        (
            base("nobody@rsalehin24.me", "me@gmail.com"),
            404,
            "account_not_found",
        ),
        (base("bad address", "me@gmail.com"), 400, "invalid_address"),
    ];
    for (body, status, code) in cases {
        put(&client, &session, body)
            .await
            .assert_error(status, code);
    }
    let negative = json!({ "email": "shop@rsalehin24.me", "destination": "me@gmail.com",
                           "enabled": true, "revision": -1 });
    put(&client, &session, negative)
        .await
        .assert_error(400, "forwarding_revision_required");
    let typed = json!({ "email": "shop@rsalehin24.me", "destination": "me@gmail.com",
                        "enabled": "yes", "revision": 0 });
    put(&client, &session, typed)
        .await
        .assert_error(422, "invalid_request");
    let unacknowledged = json!({ "email": "shop@rsalehin24.me", "acknowledged": false });
    let reply = client
        .post_in(&session, "/api/forwarding/retry", unacknowledged)
        .await;
    reply.assert_error(400, "forwarding_retry_acknowledgment_required");
    let listing = client.get_in(&session, "/api/forwarding").await;
    assert_eq!(listing.json().get("revision"), Some(&json!(0)));
}

#[tokio::test]
async fn changes_need_a_confirmation_and_reading_a_session() {
    let (client, token) = Client::new();
    let codes = client.set_up(&token).await;
    let session = client.sign_in(codes.first().expect("code")).await;
    let save = json!({ "email": "shop@rsalehin24.me", "destination": "me@gmail.com",
                       "enabled": true, "revision": 0 });
    put(&client, &session, save)
        .await
        .assert_error(403, "password_confirmation_required");
    let anonymous = exchange_with(client.app.clone(), get("/api/forwarding").as_bytes()).await;
    anonymous.assert_error(401, "authentication_required");
}
