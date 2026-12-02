//! Relay routes over HTTP (01-FRONTEND section 2.2, D-195): settings saved sealed, tests
//! against a scripted relay, receipt confirmation, history and the send budget.

#![allow(clippy::expect_used)]

#[path = "../../net/tests/relay_support/mod.rs"]
mod relay_support;
mod support;

use mailadmin_store::RelayChange;
use relay_support::{Relay, Script, relay};
use serde_json::{Value, json};
use support::client::{Client, PASSWORD, Session, text};
use support::{OWNER, exchange_with, get};

/// Signs in and re-authenticates (recovery codes 1 and 2), so settings may change.
async fn recent_session(client: &Client, token: &str) -> Session {
    let codes = client.set_up(token).await;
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
    session
}

/// Saves `relay` straight into the store: the routes accept only Brevo's host.
fn point_at(client: &Client, relay: &Relay) {
    let sealed = client
        .keys
        .seal(
            relay.settings.password.expose().as_bytes(),
            "relay-credential",
        )
        .expect("seal");
    let api_key = client.keys.seal(b"", "relay-api").expect("seal");
    let change = RelayChange {
        host: &relay.settings.host,
        port: relay.settings.port,
        username: &relay.settings.username,
        credential: &sealed,
        api_key: &api_key,
    };
    client
        .store
        .lock()
        .expect("store")
        .save_relay(&change, 1)
        .expect("save");
}

fn brevo(credential: Option<&str>) -> Value {
    let mut body = json!({
        "host": "smtp-relay.brevo.com", "port": 587, "tls_mode": "starttls",
        "username": "relay-user@example.com",
    });
    if let Some(credential) = credential {
        support::set(&mut body, "credential", json!(credential));
    }
    body
}

#[tokio::test]
async fn settings_are_saved_sealed_masked_and_kept_when_left_out() {
    let (client, token) = Client::new();
    let session = recent_session(&client, &token).await;
    let empty = client.get_in(&session, "/api/settings/relay").await;
    assert_eq!(empty.json().get("configured"), Some(&json!(false)));
    assert_eq!(empty.json().get("revision"), Some(&json!(0)));

    let reply = client
        .post_in(&session, "/api/settings/relay", brevo(None))
        .await;
    reply.assert_error(400, "relay_credential_required");
    let mut other = brevo(Some("key"));
    support::set(&mut other, "host", json!("smtp.example.org"));
    let reply = client.post_in(&session, "/api/settings/relay", other).await;
    reply.assert_error(400, "invalid_relay_endpoint");
    let mut implicit = brevo(Some("key"));
    support::set(&mut implicit, "port", json!(465));
    support::set(&mut implicit, "tls_mode", json!("tls"));
    let reply = client
        .post_in(&session, "/api/settings/relay", implicit)
        .await;
    reply.assert_error(400, "submission_requires_starttls_587");

    let saved = client
        .post_in(&session, "/api/settings/relay", brevo(Some("smtp-key-1")))
        .await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    assert_eq!(saved.json().get("configured"), Some(&json!(true)));
    assert_eq!(text(&saved.json(), "credential"), "••••••••");
    assert!(!saved.body.contains("smtp-key-1"));
    let again = client
        .post_in(&session, "/api/settings/relay", brevo(None))
        .await;
    assert_eq!(again.json().get("revision"), Some(&json!(2)));
    let stored = client
        .store
        .lock()
        .expect("store")
        .relay()
        .expect("read")
        .expect("saved");
    assert!(!stored.credential.contains("smtp-key-1"));
    let opened = client
        .keys
        .open(&stored.credential, "relay-credential")
        .expect("open");
    assert_eq!(opened, b"smtp-key-1");
}

#[tokio::test]
async fn saving_needs_reauth_and_reading_needs_a_session() {
    let (client, token) = Client::new();
    let codes = client.set_up(&token).await;
    let session = client.sign_in(codes.first().expect("code")).await;
    let reply = client
        .post_in(&session, "/api/settings/relay", brevo(Some("k")))
        .await;
    reply.assert_error(403, "recent_authentication_required");
    let anonymous = exchange_with(client.app.clone(), get("/api/settings/relay").as_bytes()).await;
    anonymous.assert_error(401, "authentication_required");
}

#[tokio::test]
async fn a_delivery_test_reaches_the_relay_and_its_receipt_makes_codes_ready() {
    let fake = relay(Script::default(), "localhost").await;
    let (client, token) = Client::trusting(std::sync::Arc::clone(&fake.settings.tls));
    let session = recent_session(&client, &token).await;
    let none = client
        .post_in(
            &session,
            "/api/settings/relay/test",
            json!({ "mode": "delivery" }),
        )
        .await;
    none.assert_error(409, "relay_not_configured");
    point_at(&client, &fake);

    let tested = client
        .post_in(
            &session,
            "/api/settings/relay/test",
            json!({ "mode": "delivery" }),
        )
        .await;
    assert_eq!(tested.status, 200, "{}", tested.body);
    assert_eq!(
        tested.json().get("smtp_accepted"),
        Some(&json!(true)),
        "{}",
        tested.body
    );
    assert_eq!(text(&tested.json(), "recipient"), OWNER);
    let id = text(&tested.json(), "test_id");
    let transcript = fake.done.await.expect("relay");
    let message = String::from_utf8_lossy(transcript.data.first().expect("message")).into_owned();
    assert!(
        message.contains(&id) && message.contains("Email delivery test"),
        "{message}"
    );
    assert!(
        transcript
            .commands
            .iter()
            .any(|command| command == "MAIL FROM:<mail@rsalehin24.me>")
    );

    let settings = client.get_in(&session, "/api/settings/relay").await;
    assert_eq!(settings.json().get("otp_ready"), Some(&json!(false)));
    let path = format!("/api/relay-tests/{id}/confirm");
    let confirmed = client.post_in(&session, &path, json!({})).await;
    assert_eq!(
        confirmed.json().get("delivery_confirmed"),
        Some(&json!(true))
    );
    let settings = client.get_in(&session, "/api/settings/relay").await;
    assert_eq!(settings.json().get("otp_ready"), Some(&json!(true)));
    let bogus = client
        .post_in(&session, "/api/relay-tests/nope/confirm", json!({}))
        .await;
    bogus.assert_error(409, "relay_test_not_confirmable");

    let page = client
        .get_in(
            &session,
            "/api/relay-tests?sender=mail@rsalehin24.me&page=1&page_size=5",
        )
        .await;
    assert_eq!(page.json().get("total"), Some(&json!(1)));
    let wrong = client
        .get_in(
            &session,
            "/api/relay-tests?sender=mail@rsalehin24.me&page_size=7",
        )
        .await;
    wrong.assert_error(400, "invalid_pagination");
}

#[tokio::test]
async fn a_mailbox_test_shows_on_the_mailbox_and_a_dead_relay_is_a_failed_connection() {
    let fake = relay(Script::default(), "localhost").await;
    let (client, token) = Client::trusting(std::sync::Arc::clone(&fake.settings.tls));
    let session = recent_session(&client, &token).await;
    point_at(&client, &fake);
    let create = json!({
        "request_id": "0f8fad5b-d9cb-469f-a165-70867728950e",
        "email": "box@rsalehin24.me", "password": "a mailbox password!",
    });
    assert_eq!(
        client
            .post_in(&session, "/api/accounts/create", create)
            .await
            .status,
        200
    );
    let listed = client.get_in(&session, "/api/accounts").await;
    let first = listed.json().get(0).cloned().expect("mailbox");
    assert_eq!(text(&first, "outbound_readiness"), "unverified");

    let tested = client
        .post_in(
            &session,
            "/api/accounts/box@rsalehin24.me/test-sender",
            json!({}),
        )
        .await;
    assert_eq!(
        tested.json().get("smtp_accepted"),
        Some(&json!(true)),
        "{}",
        tested.body
    );
    let listed = client.get_in(&session, "/api/accounts").await;
    let first = listed.json().get(0).cloned().expect("mailbox");
    assert_eq!(text(&first, "outbound_readiness"), "awaiting receipt");
    let details = client
        .get_in(&session, "/api/accounts/box%40rsalehin24.me")
        .await;
    assert_eq!(
        details.json().get("current_relay_revision"),
        Some(&json!(1))
    );
    let missing = client
        .post_in(
            &session,
            "/api/accounts/gone@rsalehin24.me/test-sender",
            json!({}),
        )
        .await;
    missing.assert_error(404, "account_not_found");

    // The scripted relay served its one connection; the next test cannot connect.
    let failed = client
        .post_in(
            &session,
            "/api/settings/relay/test",
            json!({ "mode": "connection" }),
        )
        .await;
    assert_eq!(
        failed.json().get("connection_ok"),
        Some(&json!(false)),
        "{}",
        failed.body
    );
}

#[tokio::test]
async fn delivery_tests_are_limited_to_three_per_client() {
    let (client, token) = Client::new();
    let session = recent_session(&client, &token).await;
    let saved = client
        .post_in(&session, "/api/settings/relay", brevo(Some("k")))
        .await;
    assert_eq!(saved.status, 200);
    // Pointed at a closed port: each test fails fast but still spends the budget.
    let sealed = client.keys.seal(b"k", "relay-credential").expect("seal");
    let change = RelayChange {
        host: "localhost",
        port: 9,
        username: "u",
        credential: &sealed,
        api_key: "",
    };
    client
        .store
        .lock()
        .expect("store")
        .save_relay(&change, 1)
        .expect("save");
    for _ in 0..3 {
        let reply = client
            .post_in(
                &session,
                "/api/settings/relay/test",
                json!({ "mode": "delivery" }),
            )
            .await;
        assert_eq!(reply.status, 200, "{}", reply.body);
    }
    let limited = client
        .post_in(
            &session,
            "/api/settings/relay/test",
            json!({ "mode": "delivery" }),
        )
        .await;
    limited.assert_error(429, "rate_limited");
    let connection = client
        .post_in(
            &session,
            "/api/settings/relay/test",
            json!({ "mode": "connection" }),
        )
        .await;
    assert_eq!(
        connection.status, 200,
        "connection tests send nothing and are not limited"
    );
}

#[tokio::test]
async fn without_an_api_key_the_quota_is_not_configured() {
    let (client, token) = Client::new();
    let session = recent_session(&client, &token).await;
    let quota = client.get_in(&session, "/api/settings/relay/quota").await;
    assert_eq!(text(&quota.json(), "state"), "not_configured");
    let saved = client
        .post_in(&session, "/api/settings/relay", brevo(Some("k")))
        .await;
    assert_eq!(saved.status, 200);
    let quota = client.get_in(&session, "/api/settings/relay/quota").await;
    assert_eq!(text(&quota.json(), "state"), "not_configured");
}

/// The code in a sign-in code message.
fn code_in(message: &[u8]) -> String {
    let text = String::from_utf8_lossy(message);
    let line = text
        .lines()
        .find(|line| line.starts_with("Code: "))
        .expect("code line");
    line.trim_start_matches("Code: ").trim().to_owned()
}

#[tokio::test]
async fn an_emailed_code_signs_in_once_and_resends_wait_a_minute() {
    // Two connections: the confirmed delivery test and the code mail.
    let fake = relay_support::relay_serving(Script::default(), "localhost", 2).await;
    let (client, token) = Client::trusting(std::sync::Arc::clone(&fake.settings.tls));
    let session = recent_session(&client, &token).await;
    let cookie = format!(
        "Cookie: {}\r\nX-CSRF-Token: {}\r\n",
        session.cookie, session.csrf
    );
    let path = "/api/security/email-authentication";
    let early = client
        .send("PUT", path, &cookie, &json!({ "enabled": true }))
        .await;
    early.assert_error(409, "email_delivery_confirmation_required");
    point_at(&client, &fake);
    let tested = client
        .post_in(
            &session,
            "/api/settings/relay/test",
            json!({ "mode": "delivery" }),
        )
        .await;
    let id = text(&tested.json(), "test_id");
    let confirm = format!("/api/relay-tests/{id}/confirm");
    assert_eq!(
        client.post_in(&session, &confirm, json!({})).await.status,
        200
    );
    let on = client
        .send("PUT", path, &cookie, &json!({ "enabled": true }))
        .await;
    assert_eq!(on.status, 200, "{}", on.body);

    let login = client
        .post(
            "/api/login",
            json!({ "email": OWNER, "password": PASSWORD }),
        )
        .await;
    assert_eq!(login.json().get("email_otp_available"), Some(&json!(true)));
    let challenge = text(&login.json(), "challenge");
    let sent = client
        .post(
            "/api/2fa/send-otp",
            json!({ "challenge": challenge, "purpose": "login" }),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.body);
    assert_eq!(text(&sent.json(), "state"), "sent");
    let again = client
        .post(
            "/api/2fa/send-otp",
            json!({ "challenge": challenge, "purpose": "login" }),
        )
        .await;
    again.assert_error(429, "otp_resend_limited");

    let transcript = fake.done.await.expect("relay");
    let mail = transcript.data.last().expect("code mail");
    let code = code_in(mail);
    let wrong = json!({ "challenge": challenge, "factor": "email", "code": "000000x" });
    client
        .post("/api/2fa/verify", wrong)
        .await
        .assert_error(401, "authentication_failed");
    let right = json!({ "challenge": challenge, "factor": "email", "code": code });
    let verified = client.post("/api/2fa/verify", right.clone()).await;
    assert_eq!(verified.status, 200, "{}", verified.body);
    client
        .post("/api/2fa/verify", right)
        .await
        .assert_error(401, "authentication_failed");
}

#[tokio::test]
async fn a_send_refused_by_the_budget_keeps_the_code_already_sent() {
    // Three connections: the confirmed test, the code mail and one more delivery test.
    let fake = relay_support::relay_serving(Script::default(), "localhost", 3).await;
    let (client, token) = Client::trusting(std::sync::Arc::clone(&fake.settings.tls));
    let session = recent_session(&client, &token).await;
    let cookie = format!(
        "Cookie: {}\r\nX-CSRF-Token: {}\r\n",
        session.cookie, session.csrf
    );
    point_at(&client, &fake);
    let tested = client
        .post_in(
            &session,
            "/api/settings/relay/test",
            json!({ "mode": "delivery" }),
        )
        .await;
    let confirm = format!(
        "/api/relay-tests/{}/confirm",
        text(&tested.json(), "test_id")
    );
    assert_eq!(
        client.post_in(&session, &confirm, json!({})).await.status,
        200
    );
    let path = "/api/security/email-authentication";
    let on = client
        .send("PUT", path, &cookie, &json!({ "enabled": true }))
        .await;
    assert_eq!(on.status, 200, "{}", on.body);

    let login = client
        .post(
            "/api/login",
            json!({ "email": OWNER, "password": PASSWORD }),
        )
        .await;
    let challenge = text(&login.json(), "challenge");
    let send = json!({ "challenge": challenge, "purpose": "login" });
    assert_eq!(
        client.post("/api/2fa/send-otp", send.clone()).await.status,
        200
    );
    // The third send of this client: the budget of three is now spent.
    let another = client
        .post_in(
            &session,
            "/api/settings/relay/test",
            json!({ "mode": "delivery" }),
        )
        .await;
    assert_eq!(another.status, 200, "{}", another.body);
    let refused = client.post("/api/2fa/send-otp", send).await;
    refused.assert_error(429, "rate_limited");

    let transcript = fake.done.await.expect("relay");
    let code = transcript
        .data
        .iter()
        .find(|mail| String::from_utf8_lossy(mail).contains("Code: "))
        .map(|mail| code_in(mail))
        .expect("code mail");
    let factor = json!({ "challenge": challenge, "factor": "email", "code": code });
    let verified = client.post("/api/2fa/verify", factor).await;
    assert_eq!(verified.status, 200, "{}", verified.body);
}
