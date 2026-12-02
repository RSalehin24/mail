//! Mail sent over SMTP into the real store, including a `kill -9` of the receiving process.

#![allow(clippy::expect_used, clippy::panic)]

#[allow(dead_code, reason = "each test file uses part of the support code")]
mod support;

use std::collections::HashMap;
use std::io::{BufRead, BufReader as StdBufReader, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use mailadmin_store::Store;
use support::{Client, Server, inbox_messages, open_store};

const SERVER_VARIABLE: &str = "MAILADMIN_SMTP_KILL_TEST_DIRECTORY";
const KILL_CYCLES: u64 = 15;

#[tokio::test]
async fn accepted_mail_is_in_the_inbox_with_trace_headers() {
    let server = Server::start().await;
    let mut client = Client::connect(server.address).await;
    let reply = client
        .send_message(
            "a@sender.example",
            &["mail+news@rsalehin24.me"],
            "Return-Path: <forged@x>\r\nSubject: hello\r\n\r\n.dot\r\n",
        )
        .await;
    assert!(reply.starts_with("250 2.0.0 stored as "), "{reply}");

    let messages = server.inbox("mail@rsalehin24.me");
    let text = String::from_utf8(messages.first().expect("message").clone()).expect("utf8");
    assert!(text.starts_with(
        "Return-Path: <a@sender.example>\r\n\
         Authentication-Results: mail.rsalehin24.me; test=false\r\n\
         Received: from client"
    ));
    assert!(text.ends_with("Subject: hello\r\n\r\n.dot\r\n"), "{text}");
    assert!(!text.contains("forged"));
}

#[tokio::test]
async fn mail_judged_junk_goes_to_the_junk_folder_with_the_verdict_recorded() {
    let server = Server::start().await;
    let mut client = Client::connect(server.address).await;
    let forged = "Authentication-Results: mail.rsalehin24.me; spf=pass\r\nSubject: x\r\n\r\n";
    let reply = client
        .send_message("a@spam.example", &["mail@rsalehin24.me"], forged)
        .await;
    assert!(reply.starts_with("250"), "{reply}");
    assert!(server.inbox("mail@rsalehin24.me").is_empty());
    let junk = server.junk("mail@rsalehin24.me");
    let text = String::from_utf8(junk.first().expect("message").clone()).expect("utf8");
    assert!(text.contains("Authentication-Results: mail.rsalehin24.me; test=true"));
    assert!(!text.contains("spf=pass"), "{text}");
}

#[tokio::test]
async fn several_names_of_one_mailbox_give_one_copy_and_each_mailbox_gets_its_own() {
    let server = Server::start().await;
    let mut client = Client::connect(server.address).await;
    let recipients = [
        "mail@rsalehin24.me",
        "MAIL+x@rsalehin24.me",
        "postmaster",
        "other@rsalehin24.me",
    ];
    let reply = client
        .send_message("a@b.example", &recipients, "Subject: x\r\n\r\n")
        .await;
    assert!(reply.starts_with("250"), "{reply}");
    assert_eq!(server.inbox("mail@rsalehin24.me").len(), 1);
    assert_eq!(server.inbox("other@rsalehin24.me").len(), 1);
}

#[tokio::test]
async fn unknown_recipients_and_other_domains_are_refused_at_rcpt() {
    let server = Server::start().await;
    let mut client = Client::connect(server.address).await;
    client.ask("EHLO client\r\n").await;
    client.ask("MAIL FROM:<a@b.example>\r\n").await;
    for recipient in ["nobody@rsalehin24.me", "mail@example.net"] {
        let reply = client.ask(&format!("RCPT TO:<{recipient}>\r\n")).await;
        assert!(reply.starts_with("550 5.1.1"), "{recipient}: {reply}");
    }
}

#[tokio::test]
async fn a_message_too_large_for_memory_arrives_unchanged() {
    let server = Server::start().await;
    let mut client = Client::connect(server.address).await;
    let body = format!(
        "Subject: big\r\n\r\n{}",
        format!("{}\r\n", "y".repeat(990)).repeat(3_000)
    );
    let reply = client
        .send_message("a@b.example", &["mail@rsalehin24.me"], &body)
        .await;
    assert!(reply.starts_with("250"), "{reply}");
    let stored = server.inbox("mail@rsalehin24.me");
    assert!(stored.first().expect("message").ends_with(body.as_bytes()));
    assert_eq!(std::fs::read_dir(server.spool()).expect("spool").count(), 0);
}

#[tokio::test]
async fn a_header_section_over_the_limit_is_refused() {
    let server = Server::start().await;
    let mut client = Client::connect(server.address).await;
    let body = "X-Filler: 1\r\n".repeat(1_001) + "\r\n";
    let reply = client
        .send_message("a@b.example", &["mail@rsalehin24.me"], &body)
        .await;
    assert!(reply.starts_with("552 5.3.4"), "{reply}");
    assert!(server.inbox("mail@rsalehin24.me").is_empty());
}

#[tokio::test]
async fn when_mail_cannot_be_written_the_sender_is_told_to_retry_and_the_server_stays_up() {
    use std::os::unix::fs::PermissionsExt;

    let server = Server::start().await;
    let tmp = server.directory().join("mail").join("tmp");
    let read_only = std::fs::Permissions::from_mode(0o500);
    std::fs::set_permissions(&tmp, read_only).expect("read-only");
    let mut client = Client::connect(server.address).await;
    let reply = client
        .send_message("a@b.example", &["mail@rsalehin24.me"], "Subject: x\r\n\r\n")
        .await;
    assert!(reply.starts_with("451"), "{reply}");
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700)).expect("writable");
    let reply = client
        .send_message("a@b.example", &["mail@rsalehin24.me"], "Subject: x\r\n\r\n")
        .await;
    assert!(reply.starts_with("250"), "{reply}");
    assert_eq!(server.inbox("mail@rsalehin24.me").len(), 1);
}

/// Not a real test: the server process the kill test starts. It does nothing in a normal run.
#[tokio::test]
async fn server_process() {
    let Ok(directory) = std::env::var(SERVER_VARIABLE) else {
        return;
    };
    let server = Server::start_in(Path::new(&directory)).await;
    let mut out = std::io::stdout();
    writeln!(out, "LISTENING {}", server.address).expect("announce");
    out.flush().expect("flush");
    std::future::pending::<()>().await;
}

/// Starts a server process, sends mail until it is killed after `run_for`, and returns the
/// numbers of the messages that got `250`.
async fn send_until_killed(directory: &Path, run_for: Duration, mut number: u64) -> Vec<u64> {
    let mut child = Command::new(std::env::current_exe().expect("own executable"))
        .args([
            "--exact",
            "server_process",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(SERVER_VARIABLE, directory)
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn server");
    let mut lines = StdBufReader::new(child.stdout.take().expect("pipe")).lines();
    let address = lines
        .find_map(|line| {
            let line = line.expect("line");
            line.split_once("LISTENING ")
                .map(|(_, address)| address.parse().expect("address"))
        })
        .expect("server address");
    let killer = std::thread::spawn(move || {
        std::thread::sleep(run_for);
        child.kill().expect("SIGKILL");
        child.wait().expect("wait");
    });
    let mut acknowledged = Vec::new();
    if let Some(mut client) = Client::try_connect(address).await {
        loop {
            number += 1;
            let body = format!("Subject: {number}\r\n\r\nnumber {number} end\r\n");
            let sent = client
                .try_send_message("a@b.example", &["mail@rsalehin24.me"], &body)
                .await;
            match sent {
                Some(reply) if reply.starts_with("250") => acknowledged.push(number),
                // A connection may only carry so many messages.
                Some(reply) if reply.starts_with("421") => {
                    let Some(next) = Client::try_connect(address).await else {
                        break;
                    };
                    client = next;
                }
                Some(reply) => panic!("unexpected reply: {reply}"),
                None => break,
            }
        }
    }
    killer.join().expect("killer");
    acknowledged
}

fn number_in(message: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(message).ok()?;
    let (_, rest) = text.rsplit_once("number ")?;
    rest.strip_suffix(" end\r\n")?.parse().ok()
}

#[tokio::test]
async fn every_message_answered_250_survives_kill_9() {
    let directory = tempfile::tempdir().expect("temporary directory");
    drop(open_store(directory.path()));
    let mut acknowledged = Vec::new();
    for cycle in 0..KILL_CYCLES {
        let run_for = Duration::from_millis(150 + cycle * 53 % 250);
        let numbers = send_until_killed(directory.path(), run_for, cycle * 1_000_000).await;
        acknowledged.extend(numbers);
        let mut store = Store::open(directory.path()).expect("reopen");
        let report = store.repair().expect("repair");
        assert!(report.missing_files.is_empty(), "{report:?}");
        let mut copies: HashMap<u64, usize> = HashMap::new();
        for bytes in inbox_messages(&store, "mail@rsalehin24.me") {
            let number = number_in(&bytes).expect("every stored message is whole");
            *copies.entry(number).or_default() += 1;
        }
        for number in &acknowledged {
            assert_eq!(copies.get(number), Some(&1), "message {number}");
        }
    }
    assert!(
        acknowledged.len() > 30,
        "too few deliveries to mean anything: {}",
        acknowledged.len()
    );
}
