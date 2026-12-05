//! Mailbox routes over HTTP, as the UI calls them (01-FRONTEND section 2.2), with the input
//! cases of the old `test_mailbox_validation.py`.

#![allow(clippy::expect_used)]

mod support;

use serde_json::{Value, json};
use support::client::{Client, PASSWORD, Session, text};
use support::{OWNER, exchange_with, get};

const MAILBOX_PASSWORD: &str = "a mailbox password!";

async fn signed_in() -> (Client, Session, Vec<String>) {
    let (client, token) = Client::new();
    let codes = client.set_up(&token).await;
    let session = client.sign_in(codes.first().expect("code")).await;
    (client, session, codes)
}

/// Re-authenticates with the next recovery code, which also confirms.
async fn reauth(client: &Client, session: &Session, code: &str) {
    let owner = json!({ "email": OWNER, "password": PASSWORD });
    let reply = client.post_in(session, "/api/security/reauth", owner).await;
    let challenge = text(&reply.json(), "challenge");
    let factor = json!({ "challenge": challenge, "factor": "recovery", "code": code });
    let verified = client
        .post_in(session, "/api/security/reauth/verify", factor)
        .await;
    assert_eq!(verified.status, 200, "{}", verified.body);
}

fn create_body(request_id: &str, email: &str) -> Value {
    json!({ "request_id": request_id, "email": email, "password": MAILBOX_PASSWORD })
}

const ID_1: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const ID_2: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";

#[tokio::test]
async fn create_list_and_details_and_a_repeat_is_the_same_outcome() {
    let (client, session, _) = signed_in().await;
    let created = client
        .post_in(
            &session,
            "/api/accounts/create",
            create_body(ID_1, "New@rsalehin24.me"),
        )
        .await;
    assert_eq!(created.status, 200, "{}", created.body);
    assert_eq!(text(&created.json(), "state"), "complete");
    assert_eq!(text(&created.json(), "request_id"), ID_1);
    let again = client
        .post_in(
            &session,
            "/api/accounts/create",
            create_body(ID_1, "new@rsalehin24.me"),
        )
        .await;
    assert_eq!(text(&again.json(), "state"), "complete");
    let other = client
        .post_in(
            &session,
            "/api/accounts/create",
            create_body(ID_1, "other@rsalehin24.me"),
        )
        .await;
    other.assert_error(409, "request_id_conflict");
    let taken = client
        .post_in(
            &session,
            "/api/accounts/create",
            create_body(ID_2, "new@rsalehin24.me"),
        )
        .await;
    taken.assert_error(409, "account_conflict");

    let listed = client.get_in(&session, "/api/accounts").await;
    let first = listed.json().get(0).cloned().expect("a mailbox");
    assert_eq!(text(&first, "email"), "new@rsalehin24.me");
    assert_eq!(text(&first, "status"), "ready");
    assert_eq!(first.get("credentials_present"), Some(&json!(true)));
    assert_eq!(first.get("sender_tests"), Some(&json!([])));
    assert!(first.get("password").is_none() && first.get("password_hash").is_none());

    let details = client
        .get_in(&session, "/api/accounts/new%40rsalehin24.me")
        .await;
    assert_eq!(details.status, 200, "{}", details.body);
    assert_eq!(text(&details.json(), "email"), "new@rsalehin24.me");
    assert_eq!(details.json().get("sender_history"), Some(&json!([])));
    let missing = client
        .get_in(&session, "/api/accounts/gone%40rsalehin24.me")
        .await;
    missing.assert_error(404, "account_not_found");
}

#[tokio::test]
async fn bad_addresses_passwords_and_fields_are_refused_before_anything_is_stored() {
    let (client, session, _) = signed_in().await;
    let long = format!("{}@rsalehin24.me", "x".repeat(65));
    let addresses = [
        "",
        "@rsalehin24.me",
        "outside@example.net",
        "two@@rsalehin24.me",
        "--help@rsalehin24.me",
        ".leading@rsalehin24.me",
        "trailing.@rsalehin24.me",
        "two..segments@rsalehin24.me",
        "space here@rsalehin24.me",
        "path/name@rsalehin24.me",
        "path\\name@rsalehin24.me",
        "line\nfeed@rsalehin24.me",
        "carriage\rreturn@rsalehin24.me",
        "nul\0byte@rsalehin24.me",
        long.as_str(),
        "postmaster@rsalehin24.me",
        "非ASCII@rsalehin24.me",
    ];
    let mut bodies: Vec<Value> = addresses
        .iter()
        .map(|address| create_body(ID_1, address))
        .collect();
    let base = create_body(ID_1, "valid@rsalehin24.me");
    let passwords = [
        String::new(),
        "x".repeat(15),
        format!("{} ", "é".repeat(36)),
        "x".repeat(73),
        format!("{}\r", "x".repeat(16)),
        format!("{}\n", "x".repeat(16)),
        format!("{}\0", "x".repeat(16)),
    ];
    for password in passwords {
        let mut body = base.clone();
        support::set(&mut body, "password", json!(password));
        bodies.push(body);
    }
    for (key, value) in [
        ("command", "id"),
        ("container", "maddy"),
        ("path", "/etc/shadow"),
    ] {
        let mut body = base.clone();
        support::set(&mut body, key, json!(value));
        bodies.push(body);
    }
    let mut not_a_uuid = base.clone();
    support::set(&mut not_a_uuid, "request_id", json!("not-a-uuid"));
    bodies.push(not_a_uuid);
    for (index, body) in bodies.into_iter().enumerate() {
        let reply = client.post_in(&session, "/api/accounts/create", body).await;
        assert!(
            [400, 422].contains(&reply.status),
            "{index}: {}",
            reply.body
        );
        assert_eq!(reply.header("cache-control"), Some("no-store"));
    }
    let listed = client.get_in(&session, "/api/accounts").await;
    assert_eq!(listed.json(), json!([]));
}

#[tokio::test]
async fn password_and_details_need_a_confirmation_and_never_echo_the_password() {
    let (client, session, codes) = signed_in().await;
    let email = "details@rsalehin24.me";
    let body = create_body(ID_1, email);
    assert_eq!(
        client
            .post_in(&session, "/api/accounts/create", body)
            .await
            .status,
        200
    );
    let details = json!({ "display_name": "Operations", "notes": "Account owner" });
    let path = format!("/api/accounts/{email}/metadata");
    let refused = client
        .send(
            "PATCH",
            &path,
            &format!(
                "Cookie: {}\r\nX-CSRF-Token: {}\r\n",
                session.cookie, session.csrf
            ),
            &details,
        )
        .await;
    refused.assert_error(403, "password_confirmation_required");
    reauth(&client, &session, codes.get(1).expect("code")).await;
    let saved = client
        .send(
            "PATCH",
            &path,
            &format!(
                "Cookie: {}\r\nX-CSRF-Token: {}\r\n",
                session.cookie, session.csrf
            ),
            &details,
        )
        .await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    assert_eq!(text(&saved.json(), "display_name"), "Operations");
    let listed = client.get_in(&session, "/api/accounts").await;
    let first = listed.json().get(0).cloned().expect("mailbox");
    assert_eq!(text(&first, "notes"), "Account owner");

    let reset = json!({ "request_id": ID_2, "password": "another mailbox password" });
    let path = format!("/api/accounts/{email}/password");
    let changed = client.post_in(&session, &path, reset).await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    assert_eq!(text(&changed.json(), "state"), "complete");
    assert!(!changed.body.contains("another mailbox password"));
    let missing = json!({ "request_id": ID_1, "password": "another mailbox password" });
    client
        .post_in(
            &session,
            "/api/accounts/gone@rsalehin24.me/password",
            missing,
        )
        .await
        .assert_error(404, "account_not_found");
}

#[tokio::test]
async fn client_settings_name_the_server_and_ports() {
    let (client, session, _) = signed_in().await;
    let body = create_body(ID_1, "mail@rsalehin24.me");
    assert_eq!(
        client
            .post_in(&session, "/api/accounts/create", body)
            .await
            .status,
        200
    );
    let settings = client
        .get_in(&session, "/api/accounts/mail%40rsalehin24.me/config")
        .await;
    let incoming = settings.json().get("incoming").cloned().expect("incoming");
    let outgoing = settings.json().get("outgoing").cloned().expect("outgoing");
    assert_eq!(text(&incoming, "host"), support::HOST);
    assert_eq!(incoming.get("port"), Some(&json!(993)));
    assert_eq!(outgoing.get("port"), Some(&json!(587)));
    assert_eq!(text(&outgoing, "security"), "STARTTLS");
    assert_eq!(text(&outgoing, "username"), "mail@rsalehin24.me");
}

#[tokio::test]
async fn every_mailbox_route_needs_a_session() {
    let (client, _, _) = signed_in().await;
    for path in [
        "/api/accounts",
        "/api/accounts/mail%40rsalehin24.me",
        "/api/accounts/mail%40rsalehin24.me/config",
    ] {
        let reply = exchange_with(client.app.clone(), get(path).as_bytes()).await;
        reply.assert_error(401, "authentication_required");
    }
    let anonymous = client
        .post("/api/accounts/create", create_body(ID_1, "a@rsalehin24.me"))
        .await;
    anonymous.assert_error(401, "authentication_required");
}

// Regression tests from the 2026-12-03 mailbox break-test.

#[tokio::test]
async fn an_undecodable_path_is_a_json_refusal() {
    let (client, session, _) = signed_in().await;
    let reply = client
        .get_in(&session, "/api/accounts/%FF%40rsalehin24.me")
        .await;
    reply.assert_error(400, "invalid_address");
}

#[tokio::test]
async fn without_a_session_nothing_else_of_the_request_is_looked_at() {
    let (client, _, _) = signed_in().await;
    let bogus = client
        .post("/api/accounts/create", json!({ "bogus": 1 }))
        .await;
    bogus.assert_error(401, "authentication_required");
    let path = client.post("/api/accounts/%FF/password", json!({})).await;
    path.assert_error(401, "authentication_required");
    let typed = client
        .send(
            "PATCH",
            "/api/accounts/a@rsalehin24.me/metadata",
            "",
            &json!({ "display_name": 1 }),
        )
        .await;
    typed.assert_error(401, "authentication_required");
    let security = client
        .post("/api/security/password", json!({ "unknown": true }))
        .await;
    security.assert_error(401, "authentication_required");
}

#[tokio::test]
async fn a_weak_reset_password_is_refused_before_the_mailbox_is_looked_up() {
    let (client, session, codes) = signed_in().await;
    reauth(&client, &session, codes.get(1).expect("code")).await;
    let weak = json!({ "request_id": ID_1, "password": "x" });
    let reply = client
        .post_in(
            &session,
            "/api/accounts/nobody@rsalehin24.me/password",
            weak,
        )
        .await;
    reply.assert_error(400, "invalid_mailbox_password");
}

/// D-261: the owner sees whether a mailbox signs in with two steps and can reset it (with the
/// master password confirmed, as a password reset).
#[tokio::test]
async fn the_owner_resets_a_mailboxs_two_step_sign_in_after_confirming() {
    let (client, session, codes) = signed_in().await;
    let email = "twostep@rsalehin24.me";
    let created = client
        .post_in(&session, "/api/accounts/create", create_body(ID_1, email))
        .await;
    assert_eq!(created.status, 200, "{}", created.body);
    let details = client
        .get_in(&session, &format!("/api/accounts/{email}"))
        .await;
    assert_eq!(details.json().get("two_step"), Some(&json!(false)));
    let path = format!("/api/accounts/{email}/two-step/reset");
    client
        .post_in(&session, &path, json!({}))
        .await
        .assert_error(403, "password_confirmation_required");
    reauth(&client, &session, codes.get(1).expect("code")).await;
    let reset = client.post_in(&session, &path, json!({})).await;
    assert_eq!(reset.status, 200, "{}", reset.body);
    assert_eq!(reset.json().get("was_on"), Some(&json!(false)));
    client
        .post_in(
            &session,
            "/api/accounts/gone@rsalehin24.me/two-step/reset",
            json!({}),
        )
        .await
        .assert_error(404, "account_not_found");
}

/// D-264: the owner requires two-step sign-in for a mailbox (confirmed with the master password).
#[tokio::test]
async fn the_owner_requires_two_step_after_confirming() {
    let (client, session, codes) = signed_in().await;
    let email = "required@rsalehin24.me";
    let created = client
        .post_in(&session, "/api/accounts/create", create_body(ID_1, email))
        .await;
    assert_eq!(created.status, 200, "{}", created.body);
    let path = format!("/api/accounts/{email}/two-step/required");
    client
        .post_in(&session, &path, json!({ "required": true }))
        .await
        .assert_error(403, "password_confirmation_required");
    reauth(&client, &session, codes.get(1).expect("code")).await;
    let required = client
        .post_in(&session, &path, json!({ "required": true }))
        .await;
    assert_eq!(required.status, 200, "{}", required.body);
    let details = client
        .get_in(&session, &format!("/api/accounts/{email}"))
        .await;
    assert_eq!(details.json().get("two_step_required"), Some(&json!(true)));
}
