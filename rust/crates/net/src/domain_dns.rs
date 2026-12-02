//! DNS reads for the domain checks (04-DOMAINS section 5): MX, TXT and whether a name exists.
//! A trait, so the checks run against a fixed table in tests.

use std::future::Future;
use std::pin::Pin;

use mail_auth::MessageAuthenticator;
use mail_auth::hickory_resolver::net::{DnsError, NetError};
use mail_auth::hickory_resolver::proto::rr::{RData, RecordType};
use mail_auth::hickory_resolver::system_conf::read_system_conf;

/// The answer to one lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup<T> {
    /// The name has records of the type.
    Found(T),
    /// The name or the records do not exist.
    Missing,
    /// The lookup failed (timeout, server failure): the answer is unknown.
    Failed,
}

/// One pending lookup.
pub type Answer<'a> = Pin<Box<dyn Future<Output = Lookup<Vec<String>>> + Send + 'a>>;

/// The lookups the domain checks need.
pub trait DomainDns: std::fmt::Debug + Send + Sync {
    /// The exchange names of `name`'s MX records, lower-case, without the final dot.
    fn mx<'a>(&'a self, name: &'a str) -> Answer<'a>;
    /// The TXT records of `name`, each with its strings joined.
    fn txt<'a>(&'a self, name: &'a str) -> Answer<'a>;
    /// The CNAME targets of `name` (Brevo's DKIM records are CNAMEs).
    fn cname<'a>(&'a self, name: &'a str) -> Answer<'a>;
}

/// The resolvers of `/etc/resolv.conf`.
pub struct SystemDns {
    authenticator: MessageAuthenticator,
}

impl std::fmt::Debug for SystemDns {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SystemDns")
    }
}

impl SystemDns {
    /// Reads the system resolver configuration; a lookup gives up after 5 s and two tries.
    pub fn new() -> Result<Self, NetError> {
        let (config, mut options) = read_system_conf()?;
        options.timeout = std::time::Duration::from_secs(5);
        options.attempts = 2;
        Ok(Self {
            authenticator: MessageAuthenticator::new(config, options)?,
        })
    }

    async fn records(&self, name: &str, kind: RecordType) -> Lookup<Vec<RData>> {
        match self.authenticator.resolver().lookup(name, kind).await {
            Ok(found) => Lookup::Found(
                found
                    .answers()
                    .iter()
                    .map(|record| record.data.clone())
                    .collect(),
            ),
            Err(NetError::Dns(DnsError::NoRecordsFound(_))) => Lookup::Missing,
            Err(_) => Lookup::Failed,
        }
    }
}

impl DomainDns for SystemDns {
    fn mx<'a>(&'a self, name: &'a str) -> Answer<'a> {
        Box::pin(async move { self.mx_now(name).await })
    }

    fn txt<'a>(&'a self, name: &'a str) -> Answer<'a> {
        Box::pin(async move { self.txt_now(name).await })
    }

    fn cname<'a>(&'a self, name: &'a str) -> Answer<'a> {
        Box::pin(async move { self.cname_now(name).await })
    }
}

impl SystemDns {
    async fn mx_now(&self, name: &str) -> Lookup<Vec<String>> {
        self.records(name, RecordType::MX).await.map(|data| {
            data.iter()
                .filter_map(|record| match record {
                    RData::MX(mx) => Some(host_name(&mx.exchange.to_ascii())),
                    _ => None,
                })
                .collect()
        })
    }

    async fn txt_now(&self, name: &str) -> Lookup<Vec<String>> {
        self.records(name, RecordType::TXT).await.map(|data| {
            data.iter()
                .filter_map(|record| match record {
                    RData::TXT(txt) => Some(
                        txt.txt_data
                            .iter()
                            .map(|part| String::from_utf8_lossy(part).into_owned())
                            .collect(),
                    ),
                    _ => None,
                })
                .collect()
        })
    }

    async fn cname_now(&self, name: &str) -> Lookup<Vec<String>> {
        self.records(name, RecordType::CNAME).await.map(|data| {
            data.iter()
                .filter_map(|record| match record {
                    RData::CNAME(target) => Some(host_name(&target.0.to_ascii())),
                    _ => None,
                })
                .collect()
        })
    }
}

impl<T> Lookup<T> {
    fn map<U>(self, change: impl FnOnce(T) -> U) -> Lookup<U> {
        match self {
            Self::Found(value) => Lookup::Found(change(value)),
            Self::Missing => Lookup::Missing,
            Self::Failed => Lookup::Failed,
        }
    }
}

/// Lower-case, without the root dot.
fn host_name(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}
