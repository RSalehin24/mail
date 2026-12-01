//! Dovecot's `imaptest` against the built server: random IMAP traffic with the mailbox state
//! tracked and checked. Run on request, because it needs Docker:
//!
//! `cargo test -p mailadmin --test imaptest -- --ignored --nocapture`
//!
//! `IMAPTEST_SECONDS` sets the length (default 60).

#![allow(clippy::expect_used)]

#[path = "../../net/tests/certificates/mod.rs"]
mod certificates;
mod support;

use std::net::SocketAddr;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use mailadmin_auth::PasswordHasher;
use mailadmin_core::{Address, Secret};
use mailadmin_store::Store;
use support::{Server, config};

const IMAGE: &str =
    "dovecot/imaptest@sha256:34e3a745a033e16faccf03e68309b97311cd2a42d0c377b5d983bd2b88dbf918";
const MAILBOX: &str = "mail@rsalehin24.me";
const PASSWORD: &str = "imaptest-only-password";

/// Synthetic mail for `APPEND`: plain, multipart with an attached message, and encoded
/// headers. IMAP literals cannot hold NUL, so `imaptest`'s random bytes will not do.
fn mailbox_file() -> String {
    let separator = "From sender@example.net Tue Dec  1 10:00:00 2026\n";
    let plain = "From: A <a@example.net>\nTo: mail@rsalehin24.me\nSubject: plain\n\
                 Date: Tue, 01 Dec 2026 10:00:00 +0000\nMessage-ID: <1@example.net>\n\n\
                 hello world\nsecond line\n";
    let multipart = "From: =?utf-8?q?J=C3=BC?= <j@example.net>\nTo: mail@rsalehin24.me, b@c.d\n\
                     Cc: team: x@y.z;\nSubject: =?utf-8?q?Gr=C3=BC=C3=9Fe?=\n\
                     Date: Wed, 02 Dec 2026 11:00:00 +0600\nMessage-ID: <2@example.net>\n\
                     In-Reply-To: <1@example.net>\nMIME-Version: 1.0\n\
                     Content-Type: multipart/mixed; boundary=\"b\"\n\n\
                     --b\nContent-Type: text/plain; charset=utf-8\n\npart one\n\
                     --b\nContent-Type: message/rfc822\n\nSubject: inner\n\ninner body\n\
                     --b\nContent-Type: application/octet-stream; name=\"a.bin\"\n\
                     Content-Disposition: attachment; filename=\"a.bin\"\n\
                     Content-Transfer-Encoding: base64\n\nAAECAwQFBgc=\n--b--\n";
    [plain, multipart, plain, multipart]
        .iter()
        .map(|message| format!("{separator}{message}\n"))
        .collect()
}

#[test]
#[ignore = "needs Docker; run with --ignored"]
fn imaptest_reports_no_errors() {
    // The default mix with reconnects and copies, then states chosen at random, which
    // pipelines commands in unusual orders; the second runs on what the first left behind.
    run_on_a_new_server(&[&["checkpoint=10"], &["random", "no_tracking"]]);
    // Consistency checkpoints, which only happen while every client stays signed in (so this
    // one also waits out its own wind-down). It has its own mailbox: `imaptest` itself
    // sometimes panicked when a variant that reconnects followed it.
    run_on_a_new_server(&[&["checkpoint=5", "logout=0"]]);
}

/// A data directory with the one mailbox, certificates and the mail `APPEND` sends.
/// Returns the server configuration.
fn prepare(directory: &Path) -> PathBuf {
    let pair = certificates::certificate(directory, "mail.rsalehin24.me");
    let chain = directory.join("chain.pem");
    let key = directory.join("key.pem");
    assert!(!pair.chain.is_empty() && !pair.key.is_empty());

    let config = config(directory);
    let mut text = std::fs::read_to_string(&config).expect("config");
    text.push_str(&format!(
        "[tls]\ncertificate = \"{}\"\nkey = \"{}\"\n[imap]\nlisten = \"127.0.0.1:0\"\n",
        chain.display(),
        key.display()
    ));
    std::fs::write(&config, text).expect("config");

    let address = Address::parse(MAILBOX).expect("address");
    let mut store = Store::open(&directory.join("data")).expect("open");
    store
        .ensure_primary_domain("rsalehin24.me", 1)
        .expect("domain");
    store.create_account(&address, 1).expect("account");
    let hash = PasswordHasher::new()
        .hash(&Secret::new(PASSWORD.to_owned()))
        .expect("hash");
    store
        .set_password_hash(&address, &hash, 1)
        .expect("password");
    std::fs::write(directory.join("mbox"), mailbox_file()).expect("mbox");
    config
}

fn run_on_a_new_server(variants: &[&[&str]]) {
    let directory = tempfile::tempdir().expect("temporary directory");
    let server = Server::start(&prepare(directory.path()));
    for variant in variants {
        let output = imaptest(server.address("imap"), directory.path())
            .args(*variant)
            .output()
            .expect("run docker");
        check(&output, variant);
    }
}

/// `IMAPTEST_SECONDS` sets the length; `IMAPTEST_RAWLOG=DIR` keeps what every connection
/// sent and received there.
fn imaptest(imap: SocketAddr, directory: &Path) -> Command {
    let seconds = std::env::var("IMAPTEST_SECONDS").unwrap_or_else(|_| "60".to_owned());
    let mbox = format!("{}:/mbox:ro", directory.join("mbox").display());
    let rawlog = std::env::var("IMAPTEST_RAWLOG").ok();
    let mut docker = Command::new("docker");
    docker.args(["run", "--rm", "--network", "host", "--volume", &mbox]);
    if let Some(logs) = &rawlog {
        let volume = format!("{logs}:/log");
        let owner = std::fs::metadata(logs).expect("rawlog directory");
        let user = format!("{}:{}", owner.uid(), owner.gid());
        docker.args(["--volume", &volume, "--workdir", "/log", "--user", &user]);
    }
    docker
        .arg(IMAGE)
        .args([
            format!("host={}", imap.ip()),
            format!("port={}", imap.port()),
            format!("user={MAILBOX}"),
            format!("pass={PASSWORD}"),
            format!("secs={seconds}"),
        ])
        .args(["ssl=any-cert", "clients=10", "msgs=30", "mbox=/mbox"])
        .args(["copybox=Archive"])
        .args(rawlog.map(|_| "rawlog"));
    docker
}

/// `\Recent` is never set here (`RECENT 0`), which `imaptest` reports at a checkpoint.
const NEVER_RECENT: [&str; 3] = [
    "isn't \\Recent anywhere",
    "Total RECENT count 0 !=",
    "Warning: Disabling \\Recent flag tracking",
];

fn check(output: &std::process::Output, variant: &[&str]) {
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    println!("{variant:?}\n{report}");
    let problems: Vec<&str> = report
        .lines()
        .filter(|line| {
            ["Error:", "Panic:", "Fatal:", "Warning:"]
                .iter()
                .any(|mark| line.contains(mark))
        })
        .filter(|line| !NEVER_RECENT.iter().any(|known| line.contains(known)))
        .take(40)
        .collect();
    assert!(
        output.status.success(),
        "{variant:?} failed: {:?}",
        output.status
    );
    assert!(problems.is_empty(), "{variant:?}: {problems:#?}");
}
