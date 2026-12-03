//! The boot address update (7.11, 00-INVENTORY part B 3.4): the VM's external IPv4 changes at
//! every stop and start (no static IP, $0 rule), so at service start the server reads it from
//! the Google metadata server and points its A record in Cloudflare at it. Traits, so the
//! logic is tested without either service.

use std::future::Future;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::time::Duration;

use http_body_util::Full;
use hyper::body::Bytes;

use crate::cloudflare::{ARecord, CloudflareDns, CloudflareError};
use crate::{HttpsClient, HttpsLimits};

/// The metadata server's answer for the first interface's external address.
/// By its fixed link-local address, so no DNS answer can choose where the address comes from.
const METADATA_URL: &str = "http://169.254.169.254/computeMetadata/v1/instance/\
                            network-interfaces/0/access-configs/0/external-ip";
/// As the old updater: 5 s for the metadata server.
pub const METADATA_LIMITS: HttpsLimits = HttpsLimits {
    total: Duration::from_secs(5),
    reply_bytes: 64,
};
/// Attempts at start, and the pause between them (the old unit's numbers).
const ATTEMPTS: usize = 5;
const PAUSE: Duration = Duration::from_secs(15);

/// One pending answer.
pub type Pending<'a, T> = Pin<Box<dyn Future<Output = Result<T, UpdateError>> + Send + 'a>>;

/// Why the record could not be brought up to date.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UpdateError {
    /// The metadata server did not answer with a public IPv4 address.
    #[error("external address unavailable")]
    NoAddress,
    /// The zone has no A record of that name, or more than one.
    #[error("expected exactly one A record, found {0}")]
    RecordCount(usize),
    /// Cloudflare could not be used.
    #[error(transparent)]
    Cloudflare(#[from] CloudflareError),
}

impl UpdateError {
    /// Whether trying again may help: an unanswered request may, a refusal or a zone with the
    /// wrong records will not.
    #[must_use]
    pub const fn may_pass(&self) -> bool {
        matches!(
            self,
            Self::NoAddress | Self::Cloudflare(CloudflareError::Unreachable(_))
        )
    }
}

/// Where the machine's public address comes from.
pub trait ExternalAddress: Send + Sync {
    /// The current public IPv4 address.
    fn current(&self) -> Pending<'_, Ipv4Addr>;
}

/// The zone's A records.
pub trait AddressRecords: Send + Sync {
    /// The A records named `name`.
    fn records<'a>(&'a self, name: &'a str) -> Pending<'a, Vec<ARecord>>;
    /// Points `record` at `address`.
    fn point<'a>(&'a self, record: &'a ARecord, address: Ipv4Addr) -> Pending<'a, ()>;
}

/// What an update did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Updated {
    /// The record already held the address.
    Unchanged(Ipv4Addr),
    /// The record was changed (or, in a dry run, would be).
    Changed {
        /// What it held.
        from: String,
        /// What it holds now.
        to: Ipv4Addr,
    },
}

/// Brings the A record `name` to the current address; `dry_run` only says what it would do.
pub async fn update_record(
    (address, records): (&dyn ExternalAddress, &dyn AddressRecords),
    name: &str,
    dry_run: bool,
) -> Result<Updated, UpdateError> {
    let current = address.current().await?;
    let found = records.records(name).await?;
    let [record] = found.as_slice() else {
        return Err(UpdateError::RecordCount(found.len()));
    };
    if record.content == current.to_string() {
        return Ok(Updated::Unchanged(current));
    }
    if !dry_run {
        records.point(record, current).await?;
    }
    Ok(Updated::Changed {
        from: record.content.clone(),
        to: current,
    })
}

/// The update at service start: up to five attempts 15 s apart. Every outcome is logged;
/// mail keeps running either way (only clients and MX need the record).
pub async fn update_at_start(
    sources: (&dyn ExternalAddress, &dyn AddressRecords),
    name: &str,
) -> Result<Updated, UpdateError> {
    let mut attempt = 1;
    loop {
        match update_record(sources, name, false).await {
            Err(error) if !error.may_pass() => {
                tracing::error!(component = "dns_update", record = name, %error, "address update refused");
                return Err(error);
            }
            Ok(updated) => {
                tracing::info!(component = "dns_update", record = name, outcome = ?updated, "address record checked");
                return Ok(updated);
            }
            Err(error) if attempt < ATTEMPTS => {
                tracing::warn!(component = "dns_update", record = name, attempt, %error, "address update failed, trying again");
                attempt += 1;
                tokio::time::sleep(PAUSE).await;
            }
            Err(error) => {
                tracing::error!(component = "dns_update", record = name, %error, "address update gave up");
                return Err(error);
            }
        }
    }
}

/// The Google Compute Engine metadata server.
#[derive(Debug, Clone)]
pub struct GoogleMetadata {
    http: HttpsClient,
}

impl GoogleMetadata {
    /// The metadata server, over plain HTTP (it answers on nothing else).
    #[must_use]
    pub fn new(tls: &rustls::ClientConfig) -> Self {
        Self {
            http: HttpsClient::metadata(tls, METADATA_LIMITS),
        }
    }

    async fn read(&self) -> Result<Ipv4Addr, UpdateError> {
        let request = hyper::Request::get(METADATA_URL)
            .header("metadata-flavor", "Google")
            .body(Full::new(Bytes::new()))
            .map_err(|_| UpdateError::NoAddress)?;
        let reply = self
            .http
            .send(request)
            .await
            .map_err(|_| UpdateError::NoAddress)?;
        if reply.status != 200 {
            return Err(UpdateError::NoAddress);
        }
        public_ipv4(&reply.body).ok_or(UpdateError::NoAddress)
    }
}

impl ExternalAddress for GoogleMetadata {
    fn current(&self) -> Pending<'_, Ipv4Addr> {
        Box::pin(self.read())
    }
}

impl AddressRecords for CloudflareDns {
    fn records<'a>(&'a self, name: &'a str) -> Pending<'a, Vec<ARecord>> {
        Box::pin(async move { Ok(self.a_records(name).await?) })
    }

    fn point<'a>(&'a self, record: &'a ARecord, address: Ipv4Addr) -> Pending<'a, ()> {
        Box::pin(async move { Ok(self.set_a(record, &address.to_string()).await?) })
    }
}

/// The address in `body`, if it is one the internet can reach.
fn public_ipv4(body: &[u8]) -> Option<Ipv4Addr> {
    let address: Ipv4Addr = std::str::from_utf8(body).ok()?.trim().parse().ok()?;
    let [first, second, third, _] = address.octets();
    let shared = first == 100 && (64..128).contains(&second);
    // Protocol assignments, the 6to4 relay and benchmarking, which `is_global` also refuses.
    let special = (first, second, third) == (192, 0, 0)
        || (first, second, third) == (192, 88, 99)
        || (first == 198 && (18..20).contains(&second));
    let reserved = first >= 240 || first == 0;
    let local = address.is_private()
        || address.is_loopback()
        || address.is_link_local()
        || address.is_broadcast()
        || address.is_documentation()
        || address.is_multicast();
    (!local && !shared && !reserved && !special).then_some(address)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    struct Fixed(Option<Ipv4Addr>);

    impl ExternalAddress for Fixed {
        fn current(&self) -> Pending<'_, Ipv4Addr> {
            let found = self.0.ok_or(UpdateError::NoAddress);
            Box::pin(async move { found })
        }
    }

    #[derive(Default)]
    struct Zone {
        records: Vec<ARecord>,
        pointed: Mutex<Vec<(String, Ipv4Addr)>>,
    }

    impl AddressRecords for Zone {
        fn records<'a>(&'a self, _name: &'a str) -> Pending<'a, Vec<ARecord>> {
            let found = self.records.clone();
            Box::pin(async move { Ok(found) })
        }

        fn point<'a>(&'a self, record: &'a ARecord, address: Ipv4Addr) -> Pending<'a, ()> {
            if let Ok(mut pointed) = self.pointed.lock() {
                pointed.push((record.id.clone(), address));
            }
            Box::pin(async { Ok(()) })
        }
    }

    fn record(content: &str) -> ARecord {
        ARecord {
            id: ID.to_owned(),
            name: "mail.rsalehin24.me".to_owned(),
            content: content.to_owned(),
            ttl: 1,
            proxied: false,
        }
    }

    const NEW: Ipv4Addr = Ipv4Addr::new(35, 211, 79, 14);

    #[tokio::test]
    async fn a_changed_address_is_written_and_an_equal_one_left() {
        let zone = Zone {
            records: vec![record("35.211.40.80")],
            ..Zone::default()
        };
        let sources = (
            &Fixed(Some(NEW)) as &dyn ExternalAddress,
            &zone as &dyn AddressRecords,
        );
        let dry = update_record(sources, "mail.rsalehin24.me", true).await;
        assert!(matches!(dry, Ok(Updated::Changed { .. })));
        assert!(zone.pointed.lock().is_ok_and(|pointed| pointed.is_empty()));
        let updated = update_record(sources, "mail.rsalehin24.me", false).await;
        assert_eq!(
            updated,
            Ok(Updated::Changed {
                from: "35.211.40.80".to_owned(),
                to: NEW
            })
        );
        assert!(
            zone.pointed
                .lock()
                .is_ok_and(|pointed| *pointed == [(ID.to_owned(), NEW)])
        );

        let same = Zone {
            records: vec![record("35.211.79.14")],
            ..Zone::default()
        };
        let sources = (
            &Fixed(Some(NEW)) as &dyn ExternalAddress,
            &same as &dyn AddressRecords,
        );
        let unchanged = update_record(sources, "mail.rsalehin24.me", false).await;
        assert_eq!(unchanged, Ok(Updated::Unchanged(NEW)));
        assert!(same.pointed.lock().is_ok_and(|pointed| pointed.is_empty()));
    }

    #[tokio::test]
    async fn no_address_or_not_exactly_one_record_changes_nothing() {
        let two = Zone {
            records: vec![record("192.0.2.1"), record("192.0.2.2")],
            ..Zone::default()
        };
        let sources = (
            &Fixed(Some(NEW)) as &dyn ExternalAddress,
            &two as &dyn AddressRecords,
        );
        let refused = update_record(sources, "mail.rsalehin24.me", false).await;
        assert_eq!(refused, Err(UpdateError::RecordCount(2)));
        let none = Zone::default();
        let sources = (
            &Fixed(Some(NEW)) as &dyn ExternalAddress,
            &none as &dyn AddressRecords,
        );
        let refused = update_record(sources, "mail.rsalehin24.me", false).await;
        assert_eq!(refused, Err(UpdateError::RecordCount(0)));
        let sources = (
            &Fixed(None) as &dyn ExternalAddress,
            &two as &dyn AddressRecords,
        );
        let refused = update_record(sources, "mail.rsalehin24.me", false).await;
        assert_eq!(refused, Err(UpdateError::NoAddress));
        assert!(two.pointed.lock().is_ok_and(|pointed| pointed.is_empty()));
    }

    #[tokio::test]
    async fn a_refusal_is_not_tried_again() {
        let none = Zone::default();
        let sources = (
            &Fixed(Some(NEW)) as &dyn ExternalAddress,
            &none as &dyn AddressRecords,
        );
        let quick = Duration::from_secs(1);
        let outcome = tokio::time::timeout(quick, update_at_start(sources, "mail.rsalehin24.me"))
            .await
            .expect("no 15 s pause");
        assert_eq!(outcome, Err(UpdateError::RecordCount(0)));
    }

    #[test]
    fn only_a_public_ipv4_address_is_taken() {
        assert_eq!(public_ipv4(b"35.211.79.14\n"), Some(NEW));
        for refused in [
            &b"10.142.0.2"[..],
            b"100.64.0.1",
            b"127.0.0.1",
            b"169.254.169.254",
            b"192.0.2.1",
            b"0.0.0.0",
            b"240.0.0.1",
            b"198.18.0.1",
            b"198.19.255.1",
            b"192.0.0.8",
            b"192.88.99.1",
            b"::1",
            b"not an address",
            b"",
        ] {
            assert_eq!(public_ipv4(refused), None, "{refused:?}");
        }
    }
}
