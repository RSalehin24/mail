//! A real `kill -9` while queueing and taking mail off the queue (06-TEST-STRATEGY section
//! 5.1, PLAN-TREE 6.7).
//!
//! A writer process queues messages for two recipients and removes recipients again, saying
//! each step only after the store returned. It is killed at varying moments; after each kill
//! the store is reopened and repaired: every queued recipient it reported must be there with
//! its exact message, every removal it reported must stay done, and no row may lose its file.
//! `QUEUE_KILL_CYCLES` sets the number of kills (1,000 for the stage gate; 40 by default).
#![allow(clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use mailadmin_core::Address;
use mailadmin_store::{NewOutbound, OutboundId, Store};

const WRITER_VARIABLE: &str = "MAILADMIN_QUEUE_KILL_DIRECTORY";
const CYCLES_VARIABLE: &str = "QUEUE_KILL_CYCLES";
const DEFAULT_CYCLES: u64 = 40;
const NOW: i64 = 1_764_547_200;

fn content(number: u64) -> Vec<u8> {
    let size = usize::try_from(number % 5 * 4000).expect("size");
    format!("Subject: {number}\r\n\r\n{}", "q".repeat(size)).into_bytes()
}

fn recipient(number: u64, which: u64) -> Address {
    Address::parse(&format!("r{which}-{number}@example.com")).expect("address")
}

/// Not a real test: the writer process the kill test starts. It does nothing in a normal run.
#[test]
fn queue_writer_process() {
    let Ok(directory) = std::env::var(WRITER_VARIABLE) else {
        return;
    };
    let mut store = Store::open(Path::new(&directory)).expect("open");
    store.repair().expect("repair");
    let mut out = std::io::stdout();
    let mut say = |line: String| {
        writeln!(out, "{line}").expect("write");
        out.flush().expect("flush");
    };
    let mut number = u64::from(std::process::id()) * 1_000_000;
    loop {
        number += 1;
        let bytes = content(number);
        let recipients = [recipient(number, 1), recipient(number, 2)];
        let message = NewOutbound {
            bytes: &bytes,
            sender: None,
            recipients: &recipients,
        };
        let ids = store.enqueue(message, NOW).expect("enqueue");
        for id in &ids {
            say(format!("QUEUED {} {number}", id.0));
        }
        // Half the messages lose one recipient, a quarter both (and with them the file).
        let leaving: &[OutboundId] = match number % 4 {
            0 => &ids,
            2 => ids.get(..1).unwrap_or_default(),
            _ => &[],
        };
        for id in leaving {
            say(format!("REMOVING {}", id.0));
            store.dequeue(*id).expect("dequeue");
            say(format!("REMOVED {}", id.0));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Queued(u64),
    /// Removal started but was not reported done: either state is fine.
    Removing(u64),
    Removed,
}

fn run_and_kill(directory: &Path, run_for: Duration, states: &mut BTreeMap<i64, State>) {
    let mut child = Command::new(std::env::current_exe().expect("own executable"))
        .args([
            "--exact",
            "queue_writer_process",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(WRITER_VARIABLE, directory)
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn writer");
    let output = BufReader::new(child.stdout.take().expect("pipe"));
    let reader =
        std::thread::spawn(move || output.lines().map_while(Result::ok).collect::<Vec<_>>());
    std::thread::sleep(run_for);
    child.kill().expect("SIGKILL");
    child.wait().expect("wait");
    for line in reader.join().expect("reader") {
        apply(&line, states);
    }
}

fn apply(line: &str, states: &mut BTreeMap<i64, State>) {
    let words: Vec<&str> = line.split_whitespace().collect();
    let id = |at: usize| words.get(at).and_then(|word| word.parse::<i64>().ok());
    match (words.first().copied(), id(1)) {
        (Some("QUEUED"), Some(row)) => {
            let number = words
                .get(2)
                .and_then(|word| word.parse().ok())
                .expect("number");
            assert!(
                states.insert(row, State::Queued(number)).is_none(),
                "row {row} reused"
            );
        }
        (Some("REMOVING"), Some(row)) => {
            if let Some(State::Queued(number)) = states.get(&row).copied() {
                states.insert(row, State::Removing(number));
            }
        }
        (Some("REMOVED"), Some(row)) => {
            states.insert(row, State::Removed);
        }
        _ => {}
    }
}

fn check(directory: &Path, states: &BTreeMap<i64, State>) {
    let mut store = Store::open(directory).expect("open");
    let report = store.repair().expect("repair");
    assert!(report.missing_files.is_empty(), "{report:?}");
    let rows = store.due_outbound(i64::MAX - 1, usize::MAX).expect("due");
    assert_eq!(rows.parked, 0);
    let present: BTreeMap<i64, _> = rows.rows.into_iter().map(|row| (row.id.0, row)).collect();
    for (&id, &state) in states {
        match state {
            State::Queued(number) => {
                assert!(present.contains_key(&id), "lost row {id}");
                let Some(row) = present.get(&id) else {
                    continue;
                };
                let bytes = store.outbound_message(&row.file).expect("file");
                assert_eq!(bytes, content(number), "row {id}");
                let local = row.recipient.local();
                assert!(local.ends_with(&format!("-{number}")), "row {id}: {local}");
            }
            State::Removed => assert!(!present.contains_key(&id), "removed row {id} came back"),
            State::Removing(number) => {
                if let Some(row) = present.get(&id) {
                    assert_eq!(
                        store.outbound_message(&row.file).expect("file"),
                        content(number)
                    );
                }
            }
        }
    }
}

#[test]
fn queued_mail_survives_kill_9() {
    let cycles: u64 = std::env::var(CYCLES_VARIABLE)
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(DEFAULT_CYCLES);
    let directory = tempfile::tempdir().expect("temporary directory");
    let mut states = BTreeMap::new();
    for cycle in 0..cycles {
        let run_for = Duration::from_millis(15 + cycle * 37 % 90);
        run_and_kill(directory.path(), run_for, &mut states);
        check(directory.path(), &states);
    }
    let removed = states
        .values()
        .filter(|state| **state == State::Removed)
        .count();
    assert!(
        states.len() > 50 && removed > 10,
        "too little work to mean anything: {} rows, {removed} removed",
        states.len()
    );
}
