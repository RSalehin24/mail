//! Verdicts against a DNS held in memory; the resolver has no name servers, so a name that is
//! not in the table is a lookup that could not be done.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::process::Command;
use std::sync::Mutex;
use std::time::Instant;

use mail_auth::crypto::{RsaKey, Sha256};
use mail_auth::dkim::{DkimSigner, DomainKey};
use mail_auth::dmarc::DmarcRecord;
use mail_auth::dns::TxtRecordParser;
use mail_auth::headers::HeaderWriter;
use mail_auth::hickory_resolver::config::{ResolverConfig, ResolverOpts};
use mail_auth::hickory_resolver::proto::op::ResponseCode;
use mail_auth::spf::SpfRecord;
use mail_auth::{
    DnsCache, DnsError, DnssecStatus, Error, MessageAuthenticator, Mx, Negative, RecordSet,
    ResolverCache, TxtRecord,
};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};

use super::{Arrival, SenderChecker, Verdict};

const GOOD_IP: &str = "192.0.2.1";
const OTHER_IP: &str = "198.51.100.9";
const MESSAGE: &str = "From: a@sender.example\r\nSubject: hi\r\n\r\nbody\r\n";

struct Table<K, V>(Mutex<HashMap<K, V>>);

impl<K, V> Default for Table<K, V> {
    fn default() -> Self {
        Self(Mutex::new(HashMap::new()))
    }
}

impl<K: Hash + Eq, V: Clone> ResolverCache<K, V> for Table<K, V> {
    fn get<Q>(&self, name: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.0.lock().expect("lock").get(name).cloned()
    }

    fn remove<Q>(&self, name: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.0.lock().expect("lock").remove(name)
    }

    fn insert(&self, key: K, value: V, _valid_until: Instant) {
        self.0.lock().expect("lock").insert(key, value);
    }
}

#[derive(Default)]
struct Dns {
    txt: Table<Box<str>, TxtRecord>,
    mx: Table<Box<str>, Result<RecordSet<Mx>, Negative>>,
    ipv4: Table<Box<str>, Result<RecordSet<Ipv4Addr>, Negative>>,
    ipv6: Table<Box<str>, Result<RecordSet<Ipv6Addr>, Negative>>,
    ptr: Table<IpAddr, Result<RecordSet<Box<str>>, Negative>>,
}

impl DnsCache for Dns {
    type Txt = Table<Box<str>, TxtRecord>;
    type Mx = Table<Box<str>, Result<RecordSet<Mx>, Negative>>;
    type Ipv4 = Table<Box<str>, Result<RecordSet<Ipv4Addr>, Negative>>;
    type Ipv6 = Table<Box<str>, Result<RecordSet<Ipv6Addr>, Negative>>;
    type Ptr = Table<IpAddr, Result<RecordSet<Box<str>>, Negative>>;

    fn txt(&self) -> Option<&Self::Txt> {
        Some(&self.txt)
    }
    fn mx(&self) -> Option<&Self::Mx> {
        Some(&self.mx)
    }
    fn ipv4(&self) -> Option<&Self::Ipv4> {
        Some(&self.ipv4)
    }
    fn ipv6(&self) -> Option<&Self::Ipv6> {
        Some(&self.ipv6)
    }
    fn ptr(&self) -> Option<&Self::Ptr> {
        Some(&self.ptr)
    }
}

fn records<T>(records: Vec<T>) -> RecordSet<T> {
    RecordSet {
        records: records.into(),
        dnssec_status: DnssecStatus::Indeterminate,
    }
}

impl Dns {
    fn add_txt(&self, name: &str, record: impl Into<TxtRecord>) {
        self.txt.insert(name.into(), record.into(), Instant::now());
    }

    fn no_txt(&self, name: &str) {
        let absent = Error::Dns(DnsError::RecordNotFound(ResponseCode::NXDomain));
        self.add_txt(name, TxtRecord::Error(absent));
    }

    fn add_mx(&self, domain: &str, exchanges: &[&str]) {
        let found: Vec<Mx> = exchanges
            .iter()
            .map(|exchange| Mx {
                preference: 10,
                exchanges: vec![Box::from(*exchange)].into(),
            })
            .collect();
        let key = format!("{domain}.").into_boxed_str();
        self.mx.insert(key, Ok(records(found)), Instant::now());
    }

    fn no_addresses(&self, domain: &str) {
        let key: Box<str> = format!("{domain}.").into();
        self.ipv4
            .insert(key.clone(), Ok(records(Vec::new())), Instant::now());
        self.ipv6
            .insert(key, Ok(records(Vec::new())), Instant::now());
    }

    fn spf(&self, domain: &str, text: &str) {
        let record = SpfRecord::parse(text.as_bytes()).expect("SPF");
        self.add_txt(&format!("{domain}."), record);
    }

    fn dmarc(&self, domain: &str, text: &str) {
        let record = DmarcRecord::parse(text.as_bytes()).expect("DMARC");
        self.add_txt(&format!("_dmarc.{domain}."), record);
    }
}

/// `sender.example` can receive mail and lets only `GOOD_IP` send; nothing else is published.
fn dns() -> Dns {
    let dns = Dns::default();
    dns.add_mx("sender.example", &["mx.sender.example."]);
    dns.spf("sender.example", "v=spf1 ip4:192.0.2.1 -all");
    dns.no_txt("_dmarc.sender.example.");
    dns.no_txt("_dmarc.example.");
    dns
}

fn checker(dns: Dns) -> SenderChecker<Dns> {
    let authenticator =
        MessageAuthenticator::new(ResolverConfig::default(), ResolverOpts::default())
            .expect("resolver without name servers");
    SenderChecker::with_resolver(authenticator, "mail.example.org", dns)
}

async fn judge(dns: Dns, ip: &str, sender: Option<&str>, message: &str) -> Verdict {
    let arrival = Arrival {
        peer: ip.parse().expect("address"),
        helo: "client.sender.example",
        sender,
        message: message.as_bytes(),
    };
    checker(dns).check(arrival).await
}

async fn verdict(dns: Dns, ip: &str) -> Verdict {
    judge(dns, ip, Some("a@sender.example"), MESSAGE).await
}

#[tokio::test]
async fn an_authorised_sender_goes_to_the_inbox_and_the_header_says_why() {
    let verdict = verdict(dns(), GOOD_IP).await;
    assert!(!verdict.junk, "{verdict:?}");
    let header = &verdict.header;
    assert!(
        header.starts_with("Authentication-Results: mail.example.org;"),
        "{header}"
    );
    assert!(
        header.contains("spf=pass") && header.ends_with("\r\n"),
        "{header}"
    );
}

#[tokio::test]
async fn a_hard_spf_failure_goes_to_junk_and_softer_results_do_not() {
    let failed = verdict(dns(), OTHER_IP).await;
    assert!(
        failed.junk && failed.header.contains("spf=fail"),
        "{failed:?}"
    );
    for record in ["v=spf1 ~all", "v=spf1 ?all"] {
        let soft = dns();
        soft.spf("sender.example", record);
        let verdict = verdict(soft, OTHER_IP).await;
        assert!(!verdict.junk, "{record}: {verdict:?}");
    }
}

#[tokio::test]
async fn a_sender_domain_that_cannot_receive_mail_goes_to_junk() {
    let without = dns();
    without.add_mx("sender.example", &[]);
    without.no_addresses("sender.example");
    assert!(verdict(without, GOOD_IP).await.junk);

    let refuses = dns();
    refuses.add_mx("sender.example", &["."]);
    assert!(verdict(refuses, GOOD_IP).await.junk);

    let address_only = dns();
    address_only.add_mx("sender.example", &[]);
    address_only.ipv4.insert(
        "sender.example.".into(),
        Ok(records(vec![Ipv4Addr::new(192, 0, 2, 1)])),
        Instant::now(),
    );
    assert!(!verdict(address_only, GOOD_IP).await.junk);
}

#[tokio::test]
async fn a_dns_that_cannot_be_asked_judges_nothing() {
    let verdict = verdict(Dns::default(), OTHER_IP).await;
    assert!(!verdict.junk, "{verdict:?}");
    assert!(verdict.header.contains("spf=temperror"), "{verdict:?}");
}

#[tokio::test]
async fn a_failed_dmarc_policy_goes_to_junk_unless_it_asks_for_nothing() {
    for (policy, junk) in [("reject", true), ("quarantine", true), ("none", false)] {
        let published = dns();
        published.spf("sender.example", "v=spf1 ~all");
        published.dmarc("sender.example", &format!("v=DMARC1; p={policy}"));
        let verdict = verdict(published, OTHER_IP).await;
        assert_eq!(verdict.junk, junk, "{policy}: {verdict:?}");
        assert!(verdict.header.contains("dmarc=fail"), "{verdict:?}");
    }
}

/// Signs `MESSAGE` with a throwaway key and publishes it for `sender.example`.
fn signed(dns: &Dns) -> String {
    let directory = tempfile::tempdir().expect("temporary directory");
    let key = directory.path().join("key.der");
    let run = |arguments: &[&str]| {
        let output = Command::new("/usr/bin/openssl")
            .args(arguments)
            .current_dir(directory.path())
            .output()
            .expect("run openssl");
        assert!(output.status.success(), "openssl {arguments:?}");
        output.stdout
    };
    run(&[
        "genpkey",
        "-algorithm",
        "RSA",
        "-outform",
        "DER",
        "-out",
        "key.der",
    ]);
    let public = run(&["pkey", "-in", "key.der", "-inform", "DER", "-pubout"]);
    let public: String = String::from_utf8(public)
        .expect("PEM")
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect();
    let record = format!("v=DKIM1; k=rsa; p={public}");
    dns.add_txt(
        "s._domainkey.sender.example.",
        DomainKey::parse(record.as_bytes()).expect("DKIM record"),
    );
    let der = std::fs::read(key).expect("key");
    let der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(der));
    let signature = DkimSigner::from_key(RsaKey::<Sha256>::from_key_der(der).expect("key"))
        .domain("sender.example")
        .selector("s")
        .headers(["From", "Subject"])
        .sign(MESSAGE.as_bytes())
        .expect("sign");
    format!("{}{MESSAGE}", signature.to_header())
}

#[tokio::test]
async fn an_aligned_signature_outweighs_an_spf_failure_from_a_forwarder() {
    let published = dns();
    published.dmarc("sender.example", "v=DMARC1; p=reject");
    let message = signed(&published);
    let verdict = judge(published, OTHER_IP, Some("a@sender.example"), &message).await;
    assert!(!verdict.junk, "{verdict:?}");
    for expected in ["spf=fail", "dkim=pass", "dmarc=pass"] {
        assert!(verdict.header.contains(expected), "{}", verdict.header);
    }
}

#[tokio::test]
async fn a_broken_signature_alone_does_not_junk() {
    let published = dns();
    let message = signed(&published).replace("body", "changed");
    let verdict = judge(published, GOOD_IP, Some("a@sender.example"), &message).await;
    assert!(!verdict.junk, "{verdict:?}");
    assert!(!verdict.header.contains("dkim=pass"), "{verdict:?}");
}

#[tokio::test]
async fn a_bounce_is_judged_on_the_greeting_name_and_needs_no_mail_records() {
    let published = dns();
    published.spf("client.sender.example", "v=spf1 ip4:192.0.2.1 -all");
    published.no_txt("_dmarc.client.sender.example.");
    let verdict = judge(published, GOOD_IP, None, MESSAGE).await;
    assert!(!verdict.junk, "{verdict:?}");
    assert!(verdict.header.contains("smtp.helo=client.sender.example"));
}

/// The signature header(s) put in front of `MESSAGE` by `signed`.
fn signature_of(message: &str) -> &str {
    message.strip_suffix(MESSAGE).expect("signature")
}

#[tokio::test]
async fn the_signature_cap_counts_what_the_verifier_verifies() {
    let published = dns();
    let one = signed(&published);
    let spaced = signature_of(&one).replacen("DKIM-Signature:", "DKIM-Signature :", 1);
    let many = format!("{}{MESSAGE}", spaced.repeat(100));
    let verdict = judge(published, GOOD_IP, Some("a@sender.example"), &many).await;
    let passes = verdict.header.matches("dkim=pass").count();
    assert!((1..=5).contains(&passes), "{passes}");
    assert!(verdict.header.matches("dkim=").count() <= 10);
    assert!(verdict.header.len() < 4 * 1024, "{}", verdict.header.len());
}

#[tokio::test]
async fn many_signatures_do_not_junk_mail_that_is_properly_signed() {
    let published = dns();
    published.dmarc("sender.example", "v=DMARC1; p=reject");
    let one = signed(&published);
    let unrelated = signature_of(&one).replace("d=sender.example", "d=other.example");
    let many = format!(
        "{}{}{MESSAGE}",
        unrelated.repeat(20),
        signature_of(&one).repeat(11)
    );
    let verdict = judge(published, OTHER_IP, Some("a@sender.example"), &many).await;
    assert!(!verdict.junk, "{verdict:?}");
    assert!(verdict.header.contains("dmarc=pass"), "{}", verdict.header);
}

#[tokio::test]
async fn signatures_of_other_domains_are_not_looked_up_beside_aligned_ones() {
    let published = dns();
    let one = signed(&published);
    // The other domain's key is not in the table: looking it up would fail temporarily.
    let unrelated = signature_of(&one).replace("d=sender.example", "d=slow.attacker.example");
    let message = format!("{unrelated}{one}");
    let verdict = judge(published, GOOD_IP, Some("a@sender.example"), &message).await;
    assert!(!verdict.header.contains("temperror"), "{}", verdict.header);
    assert!(verdict.header.contains("dkim=pass"), "{}", verdict.header);
}

#[tokio::test]
async fn tricks_with_the_from_header_do_not_evade_dmarc() {
    for from in [
        "From: ceo@sender.example\r\nFrom: x@attacker.example",
        "From: ceo@sender.example\r\nFrom : x@attacker.example",
        "From: ceo@sender.example, x@attacker.example",
        "From: ceo@sender.example.",
    ] {
        let published = dns();
        published.add_mx("attacker.example", &["mx.attacker.example."]);
        published.spf("attacker.example", "v=spf1 ip4:198.51.100.9 -all");
        published.no_txt("_dmarc.attacker.example.");
        published.dmarc("sender.example", "v=DMARC1; p=reject");
        let message = format!("{from}\r\n\r\nb\r\n");
        let verdict = judge(published, OTHER_IP, Some("x@attacker.example"), &message).await;
        assert!(verdict.junk, "{from}: {verdict:?}");
    }
}

#[tokio::test]
async fn forwarded_mail_is_not_junked_because_a_lookup_failed() {
    // No `_dmarc` entry at all: the lookup cannot be done.
    let published = Dns::default();
    published.add_mx("sender.example", &["mx.sender.example."]);
    published.spf("sender.example", "v=spf1 ip4:192.0.2.1 -all");
    let message = signed(&published);
    let verdict = judge(published, OTHER_IP, Some("a@sender.example"), &message).await;
    assert!(!verdict.junk, "{verdict:?}");
}

#[tokio::test]
async fn a_junk_verdict_says_why() {
    let failed = verdict(dns(), OTHER_IP).await;
    assert_eq!(failed.reason, Some("SPF failed"));
    assert_eq!(verdict(dns(), GOOD_IP).await.reason, None);
}

#[tokio::test]
async fn bytes_that_are_not_a_message_still_get_a_verdict() {
    for message in ["", "\r\n", "no headers here\r\n"] {
        let verdict = judge(dns(), GOOD_IP, Some("a@sender.example"), message).await;
        assert!(
            !verdict.junk && verdict.header.contains("spf=pass"),
            "{message:?}"
        );
    }
}
