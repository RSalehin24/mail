//! Automatic DNS for subdomains (7.15) against test doubles of Cloudflare's and Brevo's APIs:
//! the records are published once, Brevo authenticates once it sees them, a clashing record
//! stops the setup, and removing the domain takes away exactly what was created.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::sync::Arc;

use mailadmin_core::Secret;
use mailadmin_net::HttpsClient;
use mailadmin_web::dns_setup::{ApiAddresses, DnsSetup, SetupError, SetupParts};
use mailadmin_web::http::Assets;
use mailadmin_web::relay_desk::{QUOTA_LIMITS, RelayInput};
use serde_json::json;
use support::fake_apis::{Fake, Shared, brevo_values, serve_fake_apis};

const ZONE: &str = "0123456789abcdef0123456789abcdef";
const TOKEN: &str = "cloudflare-token-1";
const API_KEY: &str = "brevo-api-key-1";
const LIBRARY: &str = "library.rsalehin24.me";
const NOW: i64 = 1_800_000_000;

struct World {
    setup: DnsSetup,
    parts: support::Parts,
    fake: Shared,
    _directory: tempfile::TempDir,
}

async fn world(with_brevo_key: bool) -> World {
    let directory = tempfile::tempdir().expect("dir");
    let fake: Shared = Arc::new(std::sync::Mutex::new(Fake {
        token: Some(TOKEN.to_owned()),
        api_key: Some(API_KEY.to_owned()),
        ..Fake::default()
    }));
    let apis = serve_fake_apis(directory.path(), Arc::clone(&fake)).await;
    let (base, roots) = (apis.base, apis.roots);
    let data = directory.path().join("data");
    std::fs::create_dir_all(&data).expect("data");
    let (parts, _) = support::awaiting_setup_with(&data, (Assets::empty(), Arc::clone(&roots)));
    if with_brevo_key {
        let input = RelayInput {
            host: "smtp-relay.brevo.com".to_owned(),
            port: 587,
            tls_mode: "starttls".to_owned(),
            username: "owner@example.org".to_owned(),
            credential: Some(Secret::new("smtp-key".to_owned())),
            api_key: Some(Secret::new(API_KEY.to_owned())),
        };
        parts.dashboard.relay.save(&input, NOW).expect("relay");
    }
    parts.dashboard.domains.add(LIBRARY, NOW).expect("domain");
    let setup = DnsSetup::new(SetupParts {
        store: Arc::clone(&parts.store),
        keys: Arc::clone(&parts.keys),
        relay: parts.dashboard.relay.clone(),
        https: HttpsClient::new(&roots, QUOTA_LIMITS),
        mail_host: "mail.rsalehin24.me".to_owned(),
    })
    .with_apis(ApiAddresses {
        cloudflare: Some(format!("{base}/client/v4")),
        brevo: Some(format!("{base}/v3")),
    });
    World {
        setup,
        parts,
        fake,
        _directory: directory,
    }
}

fn setup_of(world: &World) -> (String, String) {
    let domain = world.parts.dashboard.domains.get(LIBRARY).expect("domain");
    (domain.setup, domain.setup_error)
}

fn published(world: &World) -> Vec<(String, String, String)> {
    let mut records: Vec<_> = world
        .fake
        .lock()
        .unwrap()
        .records
        .values()
        .cloned()
        .collect();
    records.sort();
    records
}

#[tokio::test]
async fn without_a_token_the_domain_stays_manual() {
    let world = world(true).await;
    world.setup.publish(LIBRARY, NOW).await;
    assert_eq!(setup_of(&world).0, "manual");
    assert!(published(&world).is_empty());
    assert_eq!(
        world.setup.status().expect("status")["configured"],
        json!(false)
    );
}

#[tokio::test]
async fn a_bad_zone_or_token_is_refused_and_the_token_is_never_shown() {
    let world = world(true).await;
    for (zone, token) in [
        ("not-a-zone", TOKEN),
        (ZONE, ""),
        (ZONE, "has spaces in it"),
    ] {
        assert_eq!(
            world.setup.save(zone, &Secret::new(token.to_owned()), NOW),
            Err(SetupError::Invalid)
        );
    }
    world
        .setup
        .save(ZONE, &Secret::new(TOKEN.to_owned()), NOW)
        .expect("save");
    let status = world.setup.status().expect("status");
    assert_eq!(status["configured"], json!(true));
    assert_eq!(status["zone_id"], json!(ZONE));
    assert_eq!(status["brevo_key_saved"], json!(true));
    assert!(!status.to_string().contains(API_KEY));
    assert!(!status.to_string().contains(TOKEN));
}

#[tokio::test]
async fn adding_publishes_every_record_and_brevo_authenticates_it() {
    let world = world(true).await;
    world
        .setup
        .save(ZONE, &Secret::new(TOKEN.to_owned()), NOW)
        .expect("save");
    world.setup.publish(LIBRARY, NOW).await;
    assert_eq!(setup_of(&world), ("done".to_owned(), String::new()));
    let wanted = |kind: &str, name: &str, content: &str| {
        (kind.to_owned(), name.to_owned(), content.to_owned())
    };
    assert_eq!(
        published(&world),
        [
            wanted(
                "CNAME",
                "brevo1._domainkey.library.rsalehin24.me",
                &brevo_values(LIBRARY).1
            ),
            wanted(
                "CNAME",
                "brevo2._domainkey.library.rsalehin24.me",
                &brevo_values(LIBRARY).2
            ),
            wanted("MX", LIBRARY, "mail.rsalehin24.me"),
            wanted("TXT", LIBRARY, &brevo_values(LIBRARY).0),
            wanted("TXT", LIBRARY, "v=spf1 include:spf.brevo.com ~all"),
        ],
        "no DMARC record: the primary's policy applies"
    );
    assert_eq!(world.fake.lock().unwrap().domains.get(LIBRARY), Some(&true));
    // Publishing again changes nothing.
    world.setup.publish(LIBRARY, NOW).await;
    assert_eq!(published(&world).len(), 5);
    assert_eq!(world.fake.lock().unwrap().unauthorized, 0);
}

#[tokio::test]
async fn removing_takes_away_exactly_what_was_created() {
    let world = world(true).await;
    // A record the owner made by hand must survive.
    world.fake.lock().unwrap().records.insert(
        format!("{:032x}", 999),
        (
            "TXT".into(),
            LIBRARY.into(),
            "google-site-verification=x".into(),
        ),
    );
    world
        .setup
        .save(ZONE, &Secret::new(TOKEN.to_owned()), NOW)
        .expect("save");
    world.setup.publish(LIBRARY, NOW).await;
    world.setup.unpublish(LIBRARY).await.expect("unpublish");
    assert_eq!(
        published(&world),
        [(
            "TXT".to_owned(),
            LIBRARY.to_owned(),
            "google-site-verification=x".to_owned()
        )]
    );
    assert!(
        world.fake.lock().unwrap().domains.is_empty(),
        "the domain is gone from Brevo"
    );
    world
        .parts
        .dashboard
        .domains
        .remove(LIBRARY, NOW)
        .expect("remove");
}

#[tokio::test]
async fn a_different_mx_already_there_stops_the_setup_without_touching_it() {
    let world = world(false).await;
    world.fake.lock().unwrap().records.insert(
        format!("{:032x}", 999),
        ("MX".into(), LIBRARY.into(), "mx.elsewhere.example".into()),
    );
    world
        .setup
        .save(ZONE, &Secret::new(TOKEN.to_owned()), NOW)
        .expect("save");
    world.setup.publish(LIBRARY, NOW).await;
    let (state, error) = setup_of(&world);
    assert_eq!(state, "failed");
    assert!(error.contains("different MX"), "{error}");
    assert_eq!(published(&world).len(), 1);
}

#[tokio::test]
async fn without_a_brevo_key_only_cloudflare_records_are_made() {
    let world = world(false).await;
    world
        .setup
        .save(ZONE, &Secret::new(TOKEN.to_owned()), NOW)
        .expect("save");
    world.setup.publish(LIBRARY, NOW).await;
    assert_eq!(
        setup_of(&world),
        (
            "done".to_owned(),
            mailadmin_web::dns_setup::NO_BREVO_KEY.to_owned()
        )
    );
    let kinds: Vec<String> = published(&world)
        .into_iter()
        .map(|(kind, _, _)| kind)
        .collect();
    assert_eq!(kinds, ["MX", "TXT"]);
}

#[tokio::test]
async fn brevo_not_seeing_the_records_yet_waits_and_a_retry_finishes() {
    let world = world(true).await;
    world
        .setup
        .save(ZONE, &Secret::new(TOKEN.to_owned()), NOW)
        .expect("save");
    // Brevo's records "not visible yet": take the DKIM record away right after publishing.
    world.setup.publish(LIBRARY, NOW).await;
    world
        .fake
        .lock()
        .unwrap()
        .domains
        .insert(LIBRARY.to_owned(), false);
    let dkim = world
        .fake
        .lock()
        .unwrap()
        .records
        .iter()
        .find(|(_, (_, _, content))| content.starts_with("b1."))
        .map(|(id, record)| (id.clone(), record.clone()))
        .expect("dkim");
    world.fake.lock().unwrap().records.remove(&dkim.0);
    world
        .parts
        .store
        .lock()
        .unwrap()
        .set_domain_setup(LIBRARY, (mailadmin_store::DomainSetup::Authenticating, ""))
        .expect("state");
    world.setup.retry_waiting(NOW + 60).await;
    assert_eq!(setup_of(&world).0, "authenticating");
    world.fake.lock().unwrap().records.insert(dkim.0, dkim.1);
    world.setup.retry_waiting(NOW + 120).await;
    assert_eq!(setup_of(&world).0, "done");
}
