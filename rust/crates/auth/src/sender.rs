//! Judging the sender of inbound mail: SPF, DKIM, DMARC and "can this domain receive mail"
//! (docs/plan/03-PROTOCOLS.md section 1.2). A failure never refuses a message: it goes to Junk.
//!
//! A DNS failure that may pass (timeout, server error) judges nothing: mail is not put in Junk
//! because a resolver was unwell.

use std::net::IpAddr;
use std::time::Duration;

use mail_auth::dkim::{DkimError, Signature};
use mail_auth::dmarc::Policy;
use mail_auth::dmarc::verify::DmarcParameters;
use mail_auth::headers::HeaderWriter;
use mail_auth::hickory_resolver::net::NetError;
use mail_auth::hickory_resolver::system_conf::read_system_conf;
use mail_auth::spf::verify::SpfParameters;
use mail_auth::{
    AuthenticatedMessage, AuthenticationResults, DkimOutput, DkimResult, DmarcResult, DnsCache,
    DnsError, Error, MessageAuthenticator, NoCache, Parameters, SpfOutput, SpfResult,
};
use tokio::time::timeout;

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
const LOOKUP_ATTEMPTS: usize = 2;
/// Each signature costs DNS queries and crypto; real mail carries one to three. Only those of
/// the `From` domain can change the verdict; a few others are checked for the record.
const MOST_ALIGNED: usize = 5;
const MOST_OTHERS: usize = 3;
/// Verification time grows with the square of the signed-header list.
const LONGEST_SIGNED_LIST: usize = 100;
const LONGEST_TAG: usize = 255;
const MOST_REPORTED: usize = 10;
/// Time for each stage, so that a slow one cannot discard what the others found. SPF has its
/// own limit of 20 s.
const MX_LIMIT: Duration = Duration::from_secs(10);
const DKIM_LIMIT: Duration = Duration::from_secs(15);
const DMARC_LIMIT: Duration = Duration::from_secs(15);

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
    /// Why it is junk; `None` when it is not.
    pub reason: Option<&'static str>,
}

/// What the `From` header and its signatures and policy showed.
#[derive(Default)]
struct Authorship {
    /// A `From` that DMARC cannot be applied to, which no honest mail has.
    deceptive: bool,
    /// The published policy asks for mail like this to be set aside.
    refused_by_policy: bool,
    aligned: bool,
    /// Something could not be looked up, so absence of a pass proves nothing.
    undetermined: bool,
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

    /// Judges one message. Check the header limits first: this parses the whole message.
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
        let unreachable = arrival.sender.is_some()
            && timeout(MX_LIMIT, self.cannot_receive_mail(domain))
                .await
                .unwrap_or(false);

        let results =
            AuthenticationResults::new(&self.hostname).with_spf_result(&spf, &spf_parameters);
        let (authorship, results) = self
            .authorship(arrival.message, (&spf, domain), results)
            .await;
        let reason = if unreachable {
            Some("the sender domain cannot receive mail")
        } else if authorship.deceptive {
            Some("the From header cannot be checked")
        } else if authorship.undetermined {
            None
        } else if authorship.refused_by_policy {
            Some("DMARC failed")
        } else if spf.result() == SpfResult::Fail && !authorship.aligned {
            Some("SPF failed")
        } else {
            None
        };
        Verdict {
            junk: reason.is_some(),
            header: results.to_header(),
            reason,
        }
    }

    /// DKIM and DMARC, which speak for the `From` header.
    async fn authorship<'r>(
        &self,
        raw: &[u8],
        (spf, mail_from_domain): (&SpfOutput, &str),
        mut results: AuthenticationResults<'r>,
    ) -> (Authorship, AuthenticationResults<'r>) {
        let mut found = Authorship::default();
        let Some(mut message) = AuthenticatedMessage::parse(raw) else {
            return (found, results);
        };
        found.deceptive = is_deceptive(&message);
        let from = from_domain(message.first_from_address());
        keep_relevant_signatures(&mut message, &from);
        let Ok(dkim) = timeout(
            DKIM_LIMIT,
            self.authenticator.verify_dkim(self.cached(&message)),
        )
        .await
        else {
            found.undetermined = true;
            return (found, results);
        };
        found.undetermined = dkim.iter().any(|output| {
            matches!(output.result(), DkimResult::TempError(_))
                && output
                    .signature()
                    .is_some_and(|signature| aligns(&signature.d, &from))
        });
        // Passes first, so that the cap on what is reported cannot hide them.
        let passed = |output: &&DkimOutput<'_>| *output.result() == DkimResult::Pass;
        let ordered = dkim
            .iter()
            .filter(passed)
            .chain(dkim.iter().filter(|output| !passed(output)));
        for output in ordered.take(MOST_REPORTED) {
            results = results.with_dkim_result(output, "");
        }
        let parameters = DmarcParameters {
            message: &message,
            dkim_output: &dkim,
            dkim2_output: None,
            mail_from_domain,
            spf_output: spf,
        };
        let evaluated = timeout(
            DMARC_LIMIT,
            self.authenticator.verify_dmarc(self.cached(parameters)),
        )
        .await;
        let Ok(dmarc) = evaluated else {
            found.undetermined = true;
            return (found, results);
        };
        let result = dmarc.result();
        found.aligned = result == DmarcResult::Pass;
        found.undetermined |= matches!(result, DmarcResult::TempError(_));
        found.refused_by_policy = matches!(result, DmarcResult::Fail(_))
            && matches!(dmarc.policy(), Policy::Quarantine | Policy::Reject);
        (found, results.with_dmarc_result(&dmarc))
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

/// More than one `From` header or domain, or a domain written with a trailing dot, is how a
/// forged author slips past DMARC: mail readers still show a sender.
fn is_deceptive(message: &AuthenticatedMessage<'_>) -> bool {
    let headers = message
        .headers()
        .iter()
        .filter(|(name, _)| name.trim_ascii_end().eq_ignore_ascii_case(b"from"))
        .count();
    let mut domains: Vec<String> = message
        .from_addresses()
        .iter()
        .map(|address| from_domain(address))
        .collect();
    domains.dedup();
    headers > 1 || domains.len() > 1 || domains.iter().any(|domain| domain.ends_with('.'))
}

fn from_domain(address: &str) -> String {
    address
        .rsplit_once('@')
        .map_or_else(String::new, |(_, domain)| domain.to_lowercase())
}

/// Relaxed alignment by names alone: one is the other or lies below it.
fn aligns(signing: &str, from: &str) -> bool {
    let signing = signing.to_lowercase();
    let below = |name: &str, parent: &str| {
        name.strip_suffix(parent)
            .is_some_and(|rest| rest.ends_with('.'))
    };
    !from.is_empty() && (signing == from || below(&signing, from) || below(from, &signing))
}

/// Leaves the signatures worth verifying: those of the `From` domain, or if there are none a
/// few others for the record. Oversized ones are never verified.
fn keep_relevant_signatures(message: &mut AuthenticatedMessage<'_>, from: &str) {
    let sane = |signature: &Signature| {
        signature.h.len() <= LONGEST_SIGNED_LIST
            && [&signature.d, &signature.s, &signature.i]
                .iter()
                .all(|tag| tag.len() <= LONGEST_TAG)
    };
    let mut any_aligned = false;
    message.retain_dkim_signatures(|signature| {
        any_aligned |= sane(signature) && aligns(&signature.d, from);
        Ok(())
    });
    let most = if any_aligned {
        MOST_ALIGNED
    } else {
        MOST_OTHERS
    };
    let mut kept = 0;
    message.retain_dkim_signatures(|signature| {
        let relevant = sane(signature) && (!any_aligned || aligns(&signature.d, from));
        if relevant && kept < most {
            kept += 1;
            Ok(())
        } else {
            // "Neutral": not looked at.
            Err(DkimError::UnsupportedVersion)
        }
    });
}

/// The name has no such records, or is not a name at all; as opposed to "could not find out".
fn is_absent(error: &Error) -> bool {
    matches!(
        error,
        Error::Parse | Error::Dns(DnsError::RecordNotFound(_))
    )
}

#[cfg(test)]
mod tests;
