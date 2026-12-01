//! A real `kill -9` while delivering (docs/plan/06-TEST-STRATEGY.md section 5.1).
//!
//! The test re-runs its own executable as a writer process, kills it at varying moments, then
//! reopens the store: every acknowledged message must be present exactly once and intact, and
//! no UID may be reused.
// The helpers below are test code too; clippy.toml only recognises `#[test]` functions.
#![allow(clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use mailadmin_core::Address;
use mailadmin_store::{Flags, FolderId, NewMessage, Store, Uid};

const WRITER_VARIABLE: &str = "MAILADMIN_KILL_TEST_DIRECTORY";
const CYCLES: u64 = 40;

fn open_inbox(directory: &Path) -> (Store, FolderId) {
    let mut store = Store::open(directory).expect("open");
    store
        .ensure_primary_domain("rsalehin24.me", 1)
        .expect("domain");
    let address = Address::parse("mail@rsalehin24.me").expect("address");
    let account = match store.find_account(&address).expect("find") {
        Some(account) => account,
        None => store.create_account(&address, 1).expect("create"),
    };
    let inbox = store
        .folders(account)
        .expect("folders")
        .first()
        .expect("inbox")
        .id;
    (store, inbox)
}

fn content(number: u64) -> Vec<u8> {
    let size = usize::try_from(number % 7 * 3000).expect("size");
    format!("Subject: {number}\r\n\r\n{}", "x".repeat(size)).into_bytes()
}

/// Not a real test: the writer process the kill test starts. It does nothing in a normal run.
#[test]
fn writer_process() {
    let Ok(directory) = std::env::var(WRITER_VARIABLE) else {
        return;
    };
    let (mut store, inbox) = open_inbox(Path::new(&directory));
    store.repair().expect("repair");
    let mut out = std::io::stdout();
    // Distinct numbers per writer process, so content identifies the delivery.
    let mut number = u64::from(std::process::id()) * 1_000_000;
    loop {
        number += 1;
        let bytes = content(number);
        let message = NewMessage {
            bytes: &bytes,
            internal_date: 1,
            flags: Flags::default(),
        };
        let uid = store.deliver(inbox, message).expect("deliver");
        writeln!(out, "ACK {} {number}", uid.0).expect("acknowledge");
        out.flush().expect("flush");
    }
}

/// Runs a writer, kills it after `run_for`, and returns what it acknowledged.
fn run_and_kill(directory: &Path, run_for: Duration) -> Vec<(u32, u64)> {
    let mut child = Command::new(std::env::current_exe().expect("own executable"))
        .args([
            "--exact",
            "writer_process",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(WRITER_VARIABLE, directory)
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn writer");
    let output = BufReader::new(child.stdout.take().expect("pipe"));
    let reader = std::thread::spawn(move || {
        output
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| parse(&line))
            .collect::<Vec<_>>()
    });
    std::thread::sleep(run_for);
    child.kill().expect("SIGKILL");
    child.wait().expect("wait");
    reader.join().expect("reader")
}

fn parse(line: &str) -> Option<(u32, u64)> {
    let mut words = line
        .split_whitespace()
        .skip_while(|word| *word != "ACK")
        .skip(1);
    Some((words.next()?.parse().ok()?, words.next()?.parse().ok()?))
}

#[test]
fn acknowledged_mail_survives_kill_9() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let mut acknowledged: BTreeMap<u32, u64> = BTreeMap::new();
    for cycle in 0..CYCLES {
        let run_for = Duration::from_millis(20 + cycle * 37 % 90);
        for (uid, number) in run_and_kill(directory.path(), run_for) {
            assert!(
                acknowledged.insert(uid, number).is_none(),
                "UID {uid} was reused"
            );
        }
        let (mut store, inbox) = open_inbox(directory.path());
        let report = store.repair().expect("repair");
        assert!(report.missing_files.is_empty(), "{report:?}");
        let stored = store.messages(inbox).expect("list");
        for (&uid, &number) in &acknowledged {
            assert!(
                stored.iter().any(|message| message.uid == Uid(uid)),
                "lost UID {uid}"
            );
            assert_eq!(
                store.read(inbox, Uid(uid)).expect("read"),
                content(number),
                "UID {uid}"
            );
        }
    }
    assert!(
        acknowledged.len() > 50,
        "too few deliveries to mean anything: {}",
        acknowledged.len()
    );
}
