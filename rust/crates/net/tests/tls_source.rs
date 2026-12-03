//! The served certificate's expiry, which the certificate alerts read (7.9, D-204).

#![allow(clippy::expect_used)]

#[path = "certificates/mod.rs"]
mod certificates;

use std::time::{SystemTime, UNIX_EPOCH};

use mailadmin_net::TlsSource;

#[test]
fn the_expiry_follows_the_certificate_served() {
    let directory = tempfile::tempdir().expect("directory");
    let first = certificates::certificate(directory.path(), "mail.example.org");
    let source = TlsSource::from_pem(&first.chain, &first.key).expect("source");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let now = i64::try_from(now).expect("time");
    let expiry = source.expiry().expect("expiry");
    // `openssl req -days 1`: valid from now for one day.
    assert!((now + 86_400 - 120..=now + 86_400 + 120).contains(&expiry));

    let refused = source.replace(b"not a certificate", &first.key);
    assert!(refused.is_err());
    assert_eq!(source.expiry(), Some(expiry));
}
