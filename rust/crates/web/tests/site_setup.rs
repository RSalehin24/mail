//! The Setup checklist (R9 10.2) against the Cloudflare and Brevo doubles: the steps' state,
//! pointing both names at the server, the primary domain's records, the backup form, and
//! finishing (refused until the names and a real certificate are in place). Issuing the
//! certificate needs Let's Encrypt and is covered by the live staging run (D-237).

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::net::Ipv4Addr;
use std::sync::Arc;

use mailadmin_core::Secret;
use mailadmin_net::{ExternalAddress, HttpsClient, HttpsLimits, Pending};
use mailadmin_store::SiteSettings;
use mailadmin_web::site_setup::{
    BackupForm, SiteSetup, SiteSetupError, SiteSetupParts, backup_secrets,
};
use support::fake_apis::{FakeWorld, fake_world};
use tokio::sync::watch;

const ZONE: &str = "0123456789abcdef0123456789abcdef";
const TOKEN: &str = "cloudflare-token-1";
const API_KEY: &str = "brevo-api-key-1";
const NOW: i64 = 1_800_000_000;
const ADDRESS: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 7);

/// The VM's address, fixed.
struct FixedAddress;

impl ExternalAddress for FixedAddress {
    fn current(&self) -> Pending<'_, Ipv4Addr> {
        Box::pin(async { Ok(ADDRESS) })
    }
}

struct Checklist {
    setup: SiteSetup,
    world: FakeWorld,
    data: tempfile::TempDir,
    restart: watch::Receiver<bool>,
}

async fn checklist() -> Checklist {
    let world = fake_world((TOKEN, API_KEY), false).await;
    let site = SiteSettings {
        primary_domain: "rsalehin24.me".to_owned(),
        mail_host: "mail.rsalehin24.me".to_owned(),
        admin_host: "admin.mail.rsalehin24.me".to_owned(),
        postmaster: "mail@rsalehin24.me".to_owned(),
        owner: "owner@example.org".to_owned(),
        acme_directory: "off".to_owned(),
        dns_update: false,
        finished: false,
    };
    world
        .parts
        .store
        .lock()
        .unwrap()
        .save_site_settings(&site, NOW)
        .expect("site");
    let data = tempfile::tempdir().expect("data");
    let (tls, _) = mailadmin_net::self_signed("mailadmin-setup").expect("certificate");
    let (restart, restarted) = watch::channel(false);
    let setup = SiteSetup::new(SiteSetupParts {
        store: Arc::clone(&world.parts.store),
        keys: Arc::clone(&world.parts.keys),
        dns: world.setup.clone(),
        relay: world.parts.dashboard.relay.clone(),
        tls: Arc::new(tls),
        data_directory: data.path().to_owned(),
        https: HttpsClient::new(&world.roots, HttpsLimits::default()),
        address: Arc::new(FixedAddress),
        restart,
    });
    Checklist {
        setup,
        world,
        data,
        restart: restarted,
    }
}

fn step(checklist: &Checklist, name: &str) -> bool {
    let listed = checklist.setup.checklist().expect("checklist");
    listed
        .get("steps")
        .and_then(|steps| steps.get(name))
        .and_then(serde_json::Value::as_bool)
        .expect("step")
}

fn records(checklist: &Checklist) -> Vec<(String, String, String)> {
    let mut found: Vec<_> = checklist
        .world
        .fake
        .lock()
        .unwrap()
        .records
        .values()
        .cloned()
        .collect();
    found.sort();
    found
}

#[tokio::test]
async fn names_need_cloudflare_then_point_both_hosts_at_the_server() {
    let checklist = checklist().await;
    assert!(!step(&checklist, "cloudflare") && !step(&checklist, "names"));
    assert!(matches!(
        checklist.setup.point_names(NOW).await,
        Err(SiteSetupError::NotReady(_))
    ));
    checklist
        .world
        .setup
        .save(ZONE, &Secret::new(TOKEN.to_owned()), NOW)
        .expect("token");
    checklist.setup.point_names(NOW).await.expect("names");
    let address = ADDRESS.to_string();
    assert_eq!(
        records(&checklist),
        [
            (
                "A".to_owned(),
                "admin.mail.rsalehin24.me".to_owned(),
                address.clone()
            ),
            (
                "A".to_owned(),
                "mail.rsalehin24.me".to_owned(),
                address.clone()
            ),
        ]
    );
    assert!(step(&checklist, "cloudflare") && step(&checklist, "names"));
    // A record left at an old address is moved, not duplicated.
    for record in checklist.world.fake.lock().unwrap().records.values_mut() {
        record.2 = "192.0.2.1".to_owned();
    }
    checklist.setup.point_names(NOW).await.expect("names again");
    assert!(
        records(&checklist)
            .iter()
            .all(|(_, _, content)| *content == address)
    );
    assert_eq!(records(&checklist).len(), 2);
}

#[tokio::test]
async fn the_primary_domain_gets_its_records_and_a_dmarc_policy_once() {
    let checklist = checklist().await;
    checklist
        .world
        .setup
        .save(ZONE, &Secret::new(TOKEN.to_owned()), NOW)
        .expect("token");
    checklist.setup.publish_records(NOW).await.expect("records");
    checklist.setup.publish_records(NOW).await.expect("again");
    let kinds: Vec<(String, String)> = records(&checklist)
        .into_iter()
        .map(|(kind, name, _)| (kind, name))
        .collect();
    assert_eq!(
        kinds,
        [
            ("MX".to_owned(), "rsalehin24.me".to_owned()),
            ("TXT".to_owned(), "_dmarc.rsalehin24.me".to_owned()),
            ("TXT".to_owned(), "rsalehin24.me".to_owned()),
        ]
    );
}

#[tokio::test]
async fn the_backup_form_is_checked_and_saved_sealed() {
    let checklist = checklist().await;
    let form = |bucket: &str, prefix: &str| BackupForm {
        endpoint: "account.r2.cloudflarestorage.com".to_owned(),
        bucket: bucket.to_owned(),
        prefix: prefix.to_owned(),
        secrets: backup_secrets(
            "backup password".to_owned(),
            "key-id".to_owned(),
            "key-secret".to_owned(),
        ),
    };
    assert!(matches!(
        checklist.setup.save_backup(&form("x", "native/"), NOW),
        Err(SiteSetupError::Invalid(_))
    ));
    assert!(matches!(
        checklist
            .setup
            .save_backup(&form("mail-backup", "../"), NOW),
        Err(SiteSetupError::Invalid(_))
    ));
    assert!(!step(&checklist, "backups"));
    checklist
        .setup
        .save_backup(&form("mail-backup", "native/"), NOW)
        .expect("saved");
    assert!(step(&checklist, "backups"));
    let status = checklist.setup.backup_status().expect("status");
    assert_eq!(
        status.get("bucket").and_then(serde_json::Value::as_str),
        Some("mail-backup")
    );
    assert!(!status.to_string().contains("key-secret"));
}

#[tokio::test]
async fn finishing_waits_for_the_names_and_a_real_certificate_then_restarts() {
    let mut checklist = checklist().await;
    assert!(matches!(
        checklist.setup.finish(NOW),
        Err(SiteSetupError::NotReady(_))
    ));
    checklist
        .world
        .setup
        .save(ZONE, &Secret::new(TOKEN.to_owned()), NOW)
        .expect("token");
    checklist.setup.point_names(NOW).await.expect("names");
    assert!(
        matches!(
            checklist.setup.finish(NOW),
            Err(SiteSetupError::NotReady(_))
        ),
        "no certificate yet"
    );
    // As if issued: the kept certificate is what counts.
    let kept = checklist.data.path().join("tls");
    std::fs::create_dir_all(&kept).expect("tls");
    std::fs::write(kept.join("chain.pem"), "chain").expect("chain");
    checklist.setup.finish(NOW).expect("finished");
    assert!(step(&checklist, "finished"));
    assert!(
        *checklist.restart.borrow_and_update(),
        "the server is asked to restart"
    );
}
