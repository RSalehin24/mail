//! The dashboard's relay work against the real relay (7.5, D-195). Ignored by default: it sends
//! mail. Run only with the owner's approval:
//!
//! ```text
//! MAILADMIN_LIVE_RELAY_USER=... MAILADMIN_LIVE_RELAY_KEY=... MAILADMIN_LIVE_TO=... \
//! [MAILADMIN_LIVE_BREVO_API_KEY=...] \
//! cargo test -p mailadmin-web --test live_relay_desk -- --ignored --nocapture
//! ```
//!
//! The login is saved sealed in a throwaway store through `RelayDesk::save`, exactly as the
//! Settings page does; a delivery test then goes from `mail@rsalehin24.me` to the owner with
//! the public web roots. With an API key the credit quota is read too. Nothing of the login or
//! key is printed.

#![allow(clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use mailadmin_core::{Address, Secret};
use mailadmin_net::{HttpsClient, trusted_roots};
use mailadmin_store::Store;
use mailadmin_web::SecretKeys;
use mailadmin_web::relay::SavedRelaySource;
use mailadmin_web::relay_desk::{DeskParts, QUOTA_LIMITS, RELAY_HOST, RelayDesk, RelayInput};

const SENDER: &str = "mail@rsalehin24.me";
const HOSTNAME: &str = "mail.rsalehin24.me";

fn variable(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

#[tokio::test]
#[ignore = "sends a real message through the relay; needs the owner's approval and a login"]
async fn the_dashboard_delivery_test_goes_out_through_the_relay() {
    let now = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs(),
    )
    .expect("time");
    let owner = variable("MAILADMIN_LIVE_TO");
    let directory = tempfile::tempdir().expect("directory");
    let store = Arc::new(Mutex::new(Store::open(directory.path()).expect("store")));
    let keys = Arc::new(SecretKeys::load_or_create(directory.path()).expect("keys"));
    let roots = trusted_roots().expect("roots");
    let desk = RelayDesk::new(DeskParts {
        source: SavedRelaySource::new(
            Arc::clone(&store),
            Arc::clone(&keys),
            (HOSTNAME, Arc::clone(&roots)),
        ),
        store,
        keys,
        https: HttpsClient::new(&roots, QUOTA_LIMITS),
        owner: owner.clone(),
        code_sender: SENDER.to_owned(),
        hostname: HOSTNAME.to_owned(),
    });
    let input = RelayInput {
        host: RELAY_HOST.to_owned(),
        port: 587,
        tls_mode: "starttls".to_owned(),
        username: variable("MAILADMIN_LIVE_RELAY_USER"),
        credential: Some(Secret::new(variable("MAILADMIN_LIVE_RELAY_KEY"))),
        api_key: std::env::var("MAILADMIN_LIVE_BREVO_API_KEY")
            .ok()
            .map(Secret::new),
    };
    desk.save(&input, now).expect("save");

    let sender = Address::parse(SENDER).expect("sender");
    let report = desk
        .test((&sender, true), "live-test", now)
        .await
        .expect("test");
    println!(
        "connection_ok={} accepted={} test_id={} to={owner}",
        report.connection_ok, report.accepted, report.id
    );
    assert!(report.connection_ok && report.accepted);

    match desk.quota().await.expect("quota") {
        None => println!("quota: no API key given, not read"),
        Some(plans) => {
            for plan in plans {
                println!(
                    "quota: {} {} {}",
                    plan.plan, plan.credits, plan.credits_type
                );
            }
        }
    }
}
