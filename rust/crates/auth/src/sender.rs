//! Judging the sender of inbound mail: SPF, DKIM, DMARC and "can this domain receive mail"
//! (docs/plan/03-PROTOCOLS.md section 1.2). A failure never refuses a message: it goes to Junk.
//!
//! A DNS failure that may pass (timeout, server error) judges nothing: mail is not put in Junk
//! because a resolver was unwell.

use std::net::IpAddr;
use std::time::Duration;

use mail_auth::dmarc::Policy;
use mail_auth::dmarc::verify::DmarcParameters;
use mail_auth::headers::HeaderWriter;
use mail_auth::hickory_resolver::net::NetError;
use mail_auth::hickory_resolver::system_conf::read_system_conf;
use mail_auth::spf::verify::SpfParameters;
use mail_auth::{
    AuthenticatedMessage, AuthenticationResults, DkimOutput, DmarcResult, DnsCache, DnsError,
    Error, MessageAuthenticator, NoCache, Parameters, SpfOutput, SpfResult,
};

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
const LOOKUP_ATTEMPTS: usize = 2;
/// Each signature costs DNS queries and crypto; real mail carries one to three.
const MOST_SIGNATURES: usize = 10;

/// One message and the connection it came over.
#[derive(Debug, Clone, Copy)]
pub struct Arrival<'a> {
    /// The client's address.
    pub peer: IpAddr,
    /// The name it gave in `HELO` or `EHLO`.
    pub helo: &'a str,
    /// `MAIL FROM`; `None` for a bounce.
    pub sender: Option<&'a str>,
    /// The message as received.
    pub message: &'a [u8],
}

/// What the checks decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    /// Whether the message belongs in Junk.
    pub junk: bool,
    /// The complete `Authentication-Results` header, CR LF included.
    pub header: String,
}

/// Runs the checks for one server name. `C` caches DNS answers in front of the resolver; the
/// resolver has its own cache, so production uses none.
pub struct SenderChecker<C: DnsCache = NoCache> {
    authenticator: MessageAuthenticator,
    hostname: String,
    cache: Option<C>,
}

impl<C: DnsCache> std::fmt::Debug for SenderChecker<C> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SenderChecker")
            .field("hostname", &self.hostname)
            .finish_non_exhaustive()
    }
}

impl SenderChecker {
    /// Checks using the resolvers of `/etc/resolv.conf`.
    pub fn system(hostname: &str) -> Result<Self, NetError> {
        let (config, mut options) = read_system_conf()?;
        options.timeout = LOOKUP_TIMEOUT;
        options.attempts = LOOKUP_ATTEMPTS;
        let authenticator = MessageAuthenticator::new(config, options)?;
        Ok(Self {
            authenticator,
            hostname: hostname.to_owned(),
            cache: None,
        })
    }
}

impl<C: DnsCache> SenderChecker<C> {
    /// Checks using this resolver, asking `cache` first.
    pub fn with_resolver(authenticator: MessageAuthenticator, hostname: &str, cache: C) -> Self {
        Self {
            authenticator,
            hostname: hostname.to_owned(),
            cache: Some(cache),
        }
    }

    /// Judges one message.
    pub async fn check(&self, arrival: Arrival<'_>) -> Verdict {
        let sender = arrival.sender.unwrap_or_default();
        let spf_parameters = match arrival.sender {
            Some(sender) => {
                SpfParameters::mail_from(arrival.peer, arrival.helo, &self.hostname, sender)
            }
            None => SpfParameters::helo(arrival.peer, arrival.helo, &self.hostname),
        };
        let spf = self
            .authenticator
            .verify_spf(self.cached(spf_parameters))
            .await;
        let domain = sender
            .rsplit_once('@')
            .map_or(arrival.helo, |(_, domain)| domain);
        let unreachable = arrival.sender.is_some() && self.cannot_receive_mail(domain).await;

        let mut results =
            AuthenticationResults::new(&self.hostname).with_spf_result(&spf, &spf_parameters);
        let mut dmarc_junk = false;
        let mut aligned = false;
        if let Some(message) = AuthenticatedMessage::parse(arrival.message) {
            let dkim = self.signatures(&message, arrival.message).await;
            let dmarc = self
                .authenticator
                .verify_dmarc(self.cached(DmarcParameters {
                    message: &message,
                    dkim_output: &dkim,
                    dkim2_output: None,
                    mail_from_domain: domain,
                    spf_output: &spf,
                }))
                .await;
            let result = dmarc.result();
            aligned = result == DmarcResult::Pass;
            dmarc_junk = matches!(result, DmarcResult::Fail(_))
                && matches!(dmarc.policy(), Policy::Quarantine | Policy::Reject);
            results = results
                .with_dkim_results(&dkim, "")
                .with_dmarc_result(&dmarc);
        }
        Verdict {
            junk: unreachable || dmarc_junk || (hard_fail(&spf) && !aligned),
            header: results.to_header(),
        }
    }

    async fn signatures<'x>(
        &'x self,
        message: &'x AuthenticatedMessage<'x>,
        raw: &[u8],
    ) -> Vec<DkimOutput<'x>> {
        if signature_count(raw) > MOST_SIGNATURES {
            return Vec::new();
        }
        self.authenticator.verify_dkim(self.cached(message)).await
    }

    /// Whether the sender's domain has neither MX nor address records, or refuses mail
    /// outright (a "null MX", RFC 7505).
    async fn cannot_receive_mail(&self, domain: &str) -> bool {
        let cache = self.cache.as_ref();
        let mx = self
            .authenticator
            .mx_lookup(domain, cache.and_then(DnsCache::mx))
            .await;
        match mx {
            Ok(set) if !set.records.is_empty() => set
                .records
                .iter()
                .flat_map(|record| record.exchanges.iter())
                .all(|exchange| exchange.trim_end_matches('.').is_empty()),
            Ok(_) => self.has_no_address(domain).await,
            Err(error) if is_absent(&error) => self.has_no_address(domain).await,
            Err(_) => false,
        }
    }

    async fn has_no_address(&self, domain: &str) -> bool {
        let cache = self.cache.as_ref();
        let ipv4 = self
            .authenticator
            .ipv4_lookup(domain, cache.and_then(DnsCache::ipv4))
            .await;
        match ipv4 {
            Ok(set) if !set.records.is_empty() => return false,
            Err(error) if !is_absent(&error) => return false,
            _ => {}
        }
        let ipv6 = self
            .authenticator
            .ipv6_lookup(domain, cache.and_then(DnsCache::ipv6))
            .await;
        match ipv6 {
            Ok(set) => set.records.is_empty(),
            Err(error) => is_absent(&error),
        }
    }

    fn cached<'x, P>(&'x self, input: P) -> Parameters<'x, P, C> {
        Parameters {
            input,
            cache: self.cache.as_ref(),
        }
    }
}

fn hard_fail(spf: &SpfOutput) -> bool {
    spf.result() == SpfResult::Fail
}

/// The name has no such records, or is not a name at all; as opposed to "could not find out".
fn is_absent(error: &Error) -> bool {
    matches!(
        error,
        Error::Parse | Error::Dns(DnsError::RecordNotFound(_))
    )
}

fn signature_count(message: &[u8]) -> usize {
    message
        .split(|&byte| byte == b'\n')
        .take_while(|line| !matches!(*line, b"" | b"\r"))
        .filter(|line| {
            line.get(..15)
                .is_some_and(|name| name.eq_ignore_ascii_case(b"dkim-signature:"))
        })
        .count()
}

#[cfg(test)]
mod tests;
