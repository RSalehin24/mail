//! Domains for the dashboard (7.7, 04-DOMAINS): subdomain names, the DNS checks of a domain
//! that receives mail directly (D-200), the records to add, and the rate-limited refresh.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mailadmin_net::{DomainDns, Lookup};
use mailadmin_store::{DomainRow, Store, StoreError};
use serde_json::{Value, json};

/// Labels that name parts of the mail service or the web site.
pub const RESERVED_LABELS: [&str; 3] = ["mail", "delivery", "www"];
const LABEL_MAX: usize = 63;
const BREVO_SPF: &str = "include:spf.brevo.com";
/// Brevo's first DKIM record; its second follows the same pattern.
const DKIM_SELECTOR: &str = "brevo1._domainkey";
/// The least time between two checks of one domain.
const CHECK_SPACING: Duration = Duration::from_secs(5);
/// Checks that must pass for `active`; DMARC is shown but does not gate.
const GATING: [&str; 4] = ["mx", "spf", "dkim", "server"];

/// Why domain work was refused. Each maps to one code the UI knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    /// Not `<label>.<primary>` with a valid label.
    #[error("invalid domain")]
    Invalid,
    /// A reserved label.
    #[error("reserved domain")]
    Reserved,
    /// It exists already.
    #[error("domain already exists")]
    Exists,
    /// No such domain.
    #[error("domain not found")]
    NotFound,
    /// The primary domain stays.
    #[error("domain primary")]
    Primary,
    /// A mailbox or rule uses it.
    #[error("domain in use")]
    InUse,
    /// Checked less than five seconds ago.
    #[error("rate limited")]
    RateLimited,
    /// A failure the client cannot fix.
    #[error("internal error")]
    Internal,
}

impl From<StoreError> for DomainError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::DomainExists => Self::Exists,
            StoreError::DomainPrimary => Self::Primary,
            StoreError::DomainInUse => Self::InUse,
            StoreError::NotFound => Self::NotFound,
            _ => Self::Internal,
        }
    }
}

/// Checks that `name` is exactly `<label>.<primary>` with an allowed label.
pub fn check_subdomain(name: &str, primary: &str) -> Result<(), DomainError> {
    let label = name
        .strip_suffix(primary)
        .and_then(|rest| rest.strip_suffix('.'))
        .ok_or(DomainError::Invalid)?;
    let valid = !label.is_empty()
        && label.len() <= LABEL_MAX
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if !valid {
        return Err(DomainError::Invalid);
    }
    if RESERVED_LABELS.contains(&label) {
        return Err(DomainError::Reserved);
    }
    Ok(())
}

/// One check's result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Check {
    /// `ok`, `fail` or `unknown`.
    pub state: &'static str,
    /// A short machine code the UI explains.
    pub reason: Option<&'static str>,
}

impl Check {
    const OK: Self = Self {
        state: "ok",
        reason: None,
    };

    const fn fail(reason: &'static str) -> Self {
        Self {
            state: "fail",
            reason: Some(reason),
        }
    }

    const fn unknown(reason: &'static str) -> Self {
        Self {
            state: "unknown",
            reason: Some(reason),
        }
    }

    fn json(self) -> Value {
        match self.reason {
            Some(reason) => json!({ "state": self.state, "reason": reason }),
            None => json!({ "state": self.state }),
        }
    }
}

/// Where a domain's mail and checks point.
#[derive(Debug, Clone, Copy)]
pub struct Names<'a> {
    /// The domain checked.
    pub domain: &'a str,
    /// The primary domain (DMARC may be inherited from it).
    pub primary: &'a str,
    /// The mail host (`mail.<primary>`), where MX must point.
    pub mail_host: &'a str,
}

/// The checks of one domain and the records that would fix the failing ones. `previous` is the
/// domain's state before: a check that could not look a record up decides nothing, so a domain
/// keeps its state until every gating check is `ok` or one fails (04 section 5).
pub async fn run_checks(dns: &dyn DomainDns, names: Names<'_>, previous: &str) -> Value {
    let checks = [
        ("mx", mx(dns, names).await),
        ("spf", spf(dns, names.domain).await),
        ("dkim", dkim(dns, names.domain).await),
        ("dmarc", dmarc(dns, names).await),
        // Every domain in the table is served here (D-203).
        ("server", Check::OK),
    ];
    let records: Vec<Value> = checks
        .iter()
        .filter(|(_, check)| check.state == "fail")
        .filter_map(|(key, _)| record_for(key, names))
        .collect();
    let gating: Vec<&str> = checks
        .iter()
        .filter(|(name, _)| GATING.contains(name))
        .map(|(_, check)| check.state)
        .collect();
    let state = if gating.contains(&"fail") {
        "pending"
    } else if gating.contains(&"unknown") {
        previous
    } else {
        "active"
    };
    let map: serde_json::Map<String, Value> = checks
        .iter()
        .map(|(key, check)| ((*key).to_owned(), check.json()))
        .collect();
    json!({
        "state": state,
        "checks": map,
        "records": records,
    })
}

async fn mx(dns: &dyn DomainDns, names: Names<'_>) -> Check {
    match dns.mx(names.domain).await {
        // A name that is a CNAME answers with no MX at all.
        Lookup::Found(hosts) if hosts.is_empty() => Check::fail("record_missing"),
        Lookup::Found(hosts) if hosts.iter().all(|host| host == names.mail_host) => Check::OK,
        Lookup::Found(_) => Check::fail("wrong_target"),
        Lookup::Missing => Check::fail("record_missing"),
        Lookup::Failed => Check::unknown("lookup_failed"),
    }
}

async fn spf(dns: &dyn DomainDns, domain: &str) -> Check {
    let records = match dns.txt(domain).await {
        Lookup::Found(records) => records,
        Lookup::Missing => return Check::fail("record_missing"),
        Lookup::Failed => return Check::unknown("lookup_failed"),
    };
    let spf: Vec<&String> = records.iter().filter(|record| is_spf(record)).collect();
    match spf.as_slice() {
        [] => Check::fail("record_missing"),
        // `+` is the default qualifier, so `+include:` is the same term.
        [one]
            if one
                .to_ascii_lowercase()
                .split_whitespace()
                .any(|term| term.strip_prefix('+').unwrap_or(term) == BREVO_SPF) =>
        {
            Check::OK
        }
        [_] => Check::fail("missing_include"),
        _ => Check::fail("multiple_records"),
    }
}

/// An SPF record: exactly `v=spf1`, then a space or the end (RFC 7208 section 4.5).
fn is_spf(record: &str) -> bool {
    let lower = record.to_ascii_lowercase();
    lower
        .strip_prefix("v=spf1")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

async fn dkim(dns: &dyn DomainDns, domain: &str) -> Check {
    match dns.cname(&format!("{DKIM_SELECTOR}.{domain}")).await {
        Lookup::Found(targets) if !targets.is_empty() => Check::OK,
        Lookup::Found(_) | Lookup::Missing => Check::fail("record_missing"),
        Lookup::Failed => Check::unknown("lookup_failed"),
    }
}

async fn dmarc(dns: &dyn DomainDns, names: Names<'_>) -> Check {
    match has_dmarc(dns, names.domain).await {
        Lookup::Found(true) => return Check::OK,
        Lookup::Failed => return Check::unknown("lookup_failed"),
        _ => {}
    }
    if names.domain == names.primary {
        return Check::fail("record_missing");
    }
    match has_dmarc(dns, names.primary).await {
        Lookup::Found(true) => Check {
            state: "ok",
            reason: Some("inherited"),
        },
        Lookup::Failed => Check::unknown("lookup_failed"),
        _ => Check::fail("record_missing"),
    }
}

async fn has_dmarc(dns: &dyn DomainDns, domain: &str) -> Lookup<bool> {
    match dns.txt(&format!("_dmarc.{domain}")).await {
        // More than one record means no policy (RFC 7489 section 6.6.3).
        Lookup::Found(records) => Lookup::Found(
            records
                .iter()
                .filter(|record| record.to_ascii_uppercase().starts_with("V=DMARC1"))
                .count()
                == 1,
        ),
        Lookup::Missing => Lookup::Found(false),
        Lookup::Failed => Lookup::Failed,
    }
}

/// The record that makes a failing check pass, as the owner adds it.
fn record_for(check: &str, names: Names<'_>) -> Option<Value> {
    let domain = names.domain;
    match check {
        "mx" => Some(
            json!({ "check": "mx", "where": "cloudflare_dns", "type": "MX",
            "name": domain, "value": names.mail_host, "priority": 10 }),
        ),
        "spf" => Some(
            json!({ "check": "spf", "where": "cloudflare_dns", "type": "TXT",
            "name": domain, "value": format!("v=spf1 {BREVO_SPF} ~all") }),
        ),
        "dkim" => Some(json!({ "check": "dkim", "where": "brevo", "type": "CNAME",
            "name": format!("{DKIM_SELECTOR}.{domain}"),
            "value": format!("b1.{}.dkim.brevo.com", domain.replace('.', "-")) })),
        "dmarc" => Some(
            json!({ "check": "dmarc", "where": "cloudflare_dns", "type": "TXT",
            "name": format!("_dmarc.{domain}"), "value": "v=DMARC1; p=none" }),
        ),
        _ => None,
    }
}

/// The dashboard's domain work.
#[derive(Debug, Clone)]
pub struct DomainsDesk {
    store: Arc<Mutex<Store>>,
    dns: Arc<dyn DomainDns>,
    primary: String,
    mail_host: String,
    last_check: Arc<Mutex<HashMap<String, Instant>>>,
}

impl DomainsDesk {
    /// Domain work over the shared store; `hostname` is the mail host MX must name.
    #[must_use]
    pub fn new(
        store: Arc<Mutex<Store>>,
        dns: Arc<dyn DomainDns>,
        (primary, hostname): (&str, &str),
    ) -> Self {
        Self {
            store,
            dns,
            primary: primary.to_owned(),
            mail_host: hostname.to_owned(),
            last_check: Arc::default(),
        }
    }

    /// The primary domain.
    #[must_use]
    pub fn primary(&self) -> &str {
        &self.primary
    }

    /// Every domain.
    pub fn list(&self) -> Result<Vec<DomainRow>, DomainError> {
        Ok(self.lock()?.domains()?)
    }

    /// One domain.
    pub fn get(&self, name: &str) -> Result<DomainRow, DomainError> {
        self.lock()?.domain(name)?.ok_or(DomainError::NotFound)
    }

    /// Adds a subdomain as `pending`.
    pub fn add(&self, name: &str, now: i64) -> Result<DomainRow, DomainError> {
        check_subdomain(name, &self.primary)?;
        let mut store = self.lock()?;
        store.add_domain(name, now)?;
        store.domain(name)?.ok_or(DomainError::Internal)
    }

    /// Removes a subdomain nothing uses.
    pub fn remove(&self, name: &str, now: i64) -> Result<(), DomainError> {
        Ok(self.lock()?.remove_domain(name, now)?)
    }

    /// Checks a domain now, at most once per five seconds, and records the result.
    pub async fn check(&self, name: &str, now: i64) -> Result<DomainRow, DomainError> {
        self.get(name)?;
        self.take_turn(name)?;
        self.refresh(name, now).await
    }

    /// Checks every domain (the background refresh); failures are left for the next round.
    pub async fn check_all(&self, now: i64) {
        let names: Vec<String> = match self.list() {
            Ok(domains) => domains.into_iter().map(|domain| domain.name).collect(),
            Err(error) => {
                tracing::warn!(component = "domains", %error, "listing domains failed");
                return;
            }
        };
        for name in names {
            if let Err(error) = self.refresh(&name, now).await {
                tracing::warn!(component = "domains", domain = %name, %error, "check failed");
            }
        }
    }

    /// Checks a domain now without taking its turn: the server's own checks (the first one
    /// after adding, the background refresh) never make the owner's check wait.
    pub async fn refresh(&self, name: &str, now: i64) -> Result<DomainRow, DomainError> {
        let previous = self.get(name)?.state;
        let names = Names {
            domain: name,
            primary: &self.primary,
            mail_host: &self.mail_host,
        };
        let report = run_checks(self.dns.as_ref(), names, &previous).await;
        let state = report
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("pending");
        let mut store = self.lock()?;
        store.record_domain_checks(name, (state, &report.to_string()), now)?;
        store.domain(name)?.ok_or(DomainError::NotFound)
    }

    fn take_turn(&self, name: &str) -> Result<(), DomainError> {
        let mut last = self.last_check.lock().map_err(|_| DomainError::Internal)?;
        let now = Instant::now();
        // Only names checked in the last few seconds matter; the rest would only pile up.
        last.retain(|_, at| now.duration_since(*at) < CHECK_SPACING);
        if last
            .get(name)
            .is_some_and(|at| now.duration_since(*at) < CHECK_SPACING)
        {
            return Err(DomainError::RateLimited);
        }
        last.insert(name.to_owned(), now);
        Ok(())
    }

    fn lock(&self) -> Result<MutexGuard<'_, Store>, DomainError> {
        self.store.lock().map_err(|_| DomainError::Internal)
    }
}

/// Refreshes every domain's checks shortly after start (so no domain shows "not checked" for
/// hours after a restart) and then every six hours, each round started up to ten minutes late
/// so restarts do not line up, until `shutdown` completes (04-DOMAINS section 5).
pub async fn refresh_checks(desk: DomainsDesk, shutdown: impl std::future::Future<Output = ()>) {
    const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
    const AFTER_START: Duration = Duration::from_secs(30);
    tokio::pin!(shutdown);
    let mut pause = AFTER_START;
    loop {
        tokio::select! {
            () = &mut shutdown => return,
            () = tokio::time::sleep(pause) => {}
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
            .unwrap_or_default();
        tokio::select! {
            () = &mut shutdown => return,
            () = desk.check_all(now) => {}
        }
        pause = EVERY + jitter();
    }
}

/// Up to ten minutes, at random.
fn jitter() -> Duration {
    use aws_lc_rs::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0_u8; 2];
    let seconds = SystemRandom::new()
        .fill(&mut bytes)
        .map_or(0, |()| u64::from(u16::from_be_bytes(bytes)) % 600);
    Duration::from_secs(seconds)
}

/// A domain in the shape the UI reads (01-FRONTEND section 6.3).
#[must_use]
pub fn domain_json(domain: &DomainRow) -> Value {
    let report: Value = domain
        .last_checks
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(Value::Null);
    let unchecked: serde_json::Map<String, Value> = ["mx", "spf", "dkim", "dmarc", "server"]
        .iter()
        .map(|key| ((*key).to_owned(), json!({ "state": "unknown" })))
        .collect();
    json!({
        "name": domain.name,
        "primary": domain.primary,
        "state": domain.state,
        "created": domain.created,
        "checked_at": domain.checked_at,
        "mailboxes": domain.mailboxes,
        "setup": domain.setup,
        "setup_error": domain.setup_error,
        "checks": report.get("checks").cloned().unwrap_or(Value::Object(unchecked)),
        "records": report.get("records").cloned().unwrap_or_else(|| json!([])),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subdomain_names_follow_the_rules() {
        let primary = "rsalehin24.me";
        assert_eq!(check_subdomain("library.rsalehin24.me", primary), Ok(()));
        assert_eq!(check_subdomain("a-1.rsalehin24.me", primary), Ok(()));
        for bad in [
            "rsalehin24.me",
            ".rsalehin24.me",
            "a.b.rsalehin24.me",
            "-a.rsalehin24.me",
            "a-.rsalehin24.me",
            "Library.rsalehin24.me",
            "li_b.rsalehin24.me",
            "library.example.org",
            "libraryrsalehin24.me",
        ] {
            assert_eq!(
                check_subdomain(bad, primary),
                Err(DomainError::Invalid),
                "{bad}"
            );
        }
        let long = format!("{}.rsalehin24.me", "a".repeat(64));
        assert_eq!(check_subdomain(&long, primary), Err(DomainError::Invalid));
        for reserved in ["mail", "delivery", "www"] {
            let name = format!("{reserved}.rsalehin24.me");
            assert_eq!(check_subdomain(&name, primary), Err(DomainError::Reserved));
        }
    }
}
