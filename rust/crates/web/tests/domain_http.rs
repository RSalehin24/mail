//! Domain routes over HTTP (01-FRONTEND section 6.3, 04-DOMAINS) against a fixed DNS table.

#![allow(clippy::expect_used)]

mod support;

use mailadmin_net::Lookup;
use serde_json::{Value, json};
use support::client::{Client, PASSWORD, Session, text};
use support::{HOST, OWNER, exchange_with, get};

/// Signed in, then confirmed and re-authenticated (recovery codes 1 and 2).
async fn recent() -> (Client, Session) {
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
    (client, session)
}

async fn delete(client: &Client, session: &Session, path: &str) -> support::Reply {
    let headers = format!(
        "Cookie: {}\r\nX-CSRF-Token: {}\r\n",
        session.cookie, session.csrf
    );
    client.send("DELETE", path, &headers, &json!({})).await
}

fn check<'a>(domain: &'a Value, key: &str) -> &'a Value {
    domain
        .get("checks")
        .and_then(|checks| checks.get(key))
        .expect("check")
}

#[tokio::test]
async fn the_primary_is_listed_and_a_subdomain_is_added_pending() {
    let (client, session) = recent().await;
    let listed = client.get_in(&session, "/api/domains").await;
    assert_eq!(text(&listed.json(), "primary"), "rsalehin24.me");
    assert_eq!(
        listed.json().get("reserved_labels"),
        Some(&json!(["mail", "delivery", "www"]))
    );
    let primary = listed
        .json()
        .get("domains")
        .and_then(|all| all.get(0))
        .cloned()
        .expect("primary");
    assert_eq!(primary.get("primary"), Some(&json!(true)));
    assert_eq!(text(check(&primary, "mx"), "state"), "unknown");

    let added = client
        .post_in(
            &session,
            "/api/domains",
            json!({ "name": "library.rsalehin24.me" }),
        )
        .await;
    assert_eq!(added.status, 200, "{}", added.body);
    assert_eq!(text(&added.json(), "state"), "pending");
    let again = client
        .post_in(
            &session,
            "/api/domains",
            json!({ "name": "library.rsalehin24.me" }),
        )
        .await;
    again.assert_error(409, "domain_already_exists");
    let reserved = client
        .post_in(
            &session,
            "/api/domains",
            json!({ "name": "mail.rsalehin24.me" }),
        )
        .await;
    reserved.assert_error(403, "reserved_domain");
    let invalid = client
        .post_in(
            &session,
            "/api/domains",
            json!({ "name": "a.b.rsalehin24.me" }),
        )
        .await;
    invalid.assert_error(422, "invalid_domain");
}

#[tokio::test]
async fn checks_turn_a_working_subdomain_active_and_list_records_for_a_broken_one() {
    let (client, session) = recent().await;
    for name in ["library.rsalehin24.me", "cloud.rsalehin24.me"] {
        let added = client
            .post_in(&session, "/api/domains", json!({ "name": name }))
            .await;
        assert_eq!(added.status, 200, "{}", added.body);
    }
    client.dns.complete("library.rsalehin24.me");
    client.dns.txt.lock().expect("txt").insert(
        "_dmarc.rsalehin24.me".into(),
        Lookup::Found(vec!["v=DMARC1; p=quarantine".into()]),
    );
    let checked = client
        .post_in(
            &session,
            "/api/domains/library.rsalehin24.me/check",
            json!({}),
        )
        .await;
    assert_eq!(checked.status, 200, "{}", checked.body);
    let library = checked.json();
    assert_eq!(text(&library, "state"), "active");
    assert_eq!(text(check(&library, "dmarc"), "reason"), "inherited");
    assert_eq!(library.get("records"), Some(&json!([])));
    let soon = client
        .post_in(
            &session,
            "/api/domains/library.rsalehin24.me/check",
            json!({}),
        )
        .await;
    soon.assert_error(429, "rate_limited");

    client.dns.mx.lock().expect("mx").insert(
        "cloud.rsalehin24.me".into(),
        Lookup::Found(vec!["route1.mx.cloudflare.net".into()]),
    );
    client.dns.txt.lock().expect("txt").insert(
        "cloud.rsalehin24.me".into(),
        Lookup::Found(vec![
            "v=spf1 -all".into(),
            "v=spf1 include:spf.brevo.com ~all".into(),
        ]),
    );
    client.dns.cname.lock().expect("cname").insert(
        "brevo1._domainkey.cloud.rsalehin24.me".into(),
        Lookup::Failed,
    );
    let broken = client
        .post_in(
            &session,
            "/api/domains/cloud.rsalehin24.me/check",
            json!({}),
        )
        .await;
    let cloud = broken.json();
    assert_eq!(text(&cloud, "state"), "pending");
    assert_eq!(text(check(&cloud, "mx"), "reason"), "wrong_target");
    assert_eq!(text(check(&cloud, "spf"), "reason"), "multiple_records");
    assert_eq!(text(check(&cloud, "dkim"), "state"), "unknown");
    let records = cloud
        .get("records")
        .and_then(Value::as_array)
        .expect("records");
    let mx = records
        .iter()
        .find(|record| record.get("check") == Some(&json!("mx")))
        .expect("mx record");
    assert_eq!(text(mx, "value"), HOST);
    assert_eq!(mx.get("priority"), Some(&json!(10)));
    let missing = client
        .post_in(&session, "/api/domains/none.rsalehin24.me/check", json!({}))
        .await;
    missing.assert_error(404, "domain_not_found");
}

#[tokio::test]
async fn mailboxes_wait_for_an_active_domain_unless_the_owner_insists() {
    let (client, session) = recent().await;
    let added = client
        .post_in(
            &session,
            "/api/domains",
            json!({ "name": "library.rsalehin24.me" }),
        )
        .await;
    assert_eq!(added.status, 200);
    let create = |id: &str, insist: bool| {
        json!({ "request_id": id, "email": "books@library.rsalehin24.me",
                "password": "a mailbox password!", "allow_pending_domain": insist })
    };
    let waiting = client
        .post_in(
            &session,
            "/api/accounts/create",
            create("0f8fad5b-d9cb-469f-a165-70867728950e", false),
        )
        .await;
    waiting.assert_error(409, "domain_not_active");
    let insisted = client
        .post_in(
            &session,
            "/api/accounts/create",
            create("7c9e6679-7425-40de-944b-e07fc1f90ae7", true),
        )
        .await;
    assert_eq!(insisted.status, 200, "{}", insisted.body);
    let unknown = json!({ "request_id": "16fd2706-8baf-433b-82eb-8c7fada847da",
                          "email": "x@other.rsalehin24.me", "password": "a mailbox password!" });
    client
        .post_in(&session, "/api/accounts/create", unknown)
        .await
        .assert_error(400, "invalid_address");

    let in_use = delete(&client, &session, "/api/domains/library.rsalehin24.me").await;
    in_use.assert_error(409, "domain_in_use");
    let primary = delete(&client, &session, "/api/domains/rsalehin24.me").await;
    primary.assert_error(403, "domain_primary");
    let listed = client.get_in(&session, "/api/domains").await;
    let library = listed
        .json()
        .get("domains")
        .and_then(|all| all.get(1))
        .cloned()
        .expect("row");
    assert_eq!(library.get("mailboxes"), Some(&json!(1)));
}

#[tokio::test]
async fn removing_needs_reauth_and_an_unused_domain() {
    let (client, token) = Client::new();
    let codes = client.set_up(&token).await;
    let session = client.sign_in(codes.first().expect("code")).await;
    let owner = json!({ "email": OWNER, "password": PASSWORD });
    assert_eq!(
        client
            .post_in(&session, "/api/security/confirm", owner)
            .await
            .status,
        200
    );
    let added = client
        .post_in(
            &session,
            "/api/domains",
            json!({ "name": "cloud.rsalehin24.me" }),
        )
        .await;
    assert_eq!(added.status, 200, "{}", added.body);
    let refused = delete(&client, &session, "/api/domains/cloud.rsalehin24.me").await;
    refused.assert_error(403, "recent_authentication_required");
    let anonymous = exchange_with(client.app.clone(), get("/api/domains").as_bytes()).await;
    anonymous.assert_error(401, "authentication_required");

    let (client, session) = recent().await;
    let added = client
        .post_in(
            &session,
            "/api/domains",
            json!({ "name": "cloud.rsalehin24.me" }),
        )
        .await;
    assert_eq!(added.status, 200);
    let removed = delete(&client, &session, "/api/domains/cloud.rsalehin24.me").await;
    assert_eq!(removed.json(), json!({ "removed": true }));
    let gone = delete(&client, &session, "/api/domains/cloud.rsalehin24.me").await;
    gone.assert_error(404, "domain_not_found");
}
