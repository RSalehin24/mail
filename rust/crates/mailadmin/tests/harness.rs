//! The harness corpus against the built server, compared with the replies 03-PROTOCOLS asks
//! for (`rust/harness/expected-rust.json`). Run on request, because the sender checks ask
//! public DNS:
//!
//! `cargo test -p mailadmin --test harness -- --ignored`

#![allow(clippy::expect_used)]

mod support;

use std::path::Path;
use std::process::Command;

use mailadmin_core::Address;
use mailadmin_store::Store;
use support::{Server, config};

fn harness(file: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../harness")
        .join(file)
}

fn python(arguments: &[&Path]) -> bool {
    Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .args(arguments)
        .status()
        .expect("run python3")
        .success()
}

#[test]
#[ignore = "asks public DNS; run with --ignored"]
fn the_corpus_is_answered_as_the_design_says() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let config = config(directory.path());
    let mailbox = Address::parse("mail@rsalehin24.me").expect("address");
    let mut store = Store::open(&directory.path().join("data")).expect("open");
    store
        .ensure_primary_domain("rsalehin24.me", 1)
        .expect("domain");
    store.create_account(&mailbox, 1).expect("account");
    drop(store);

    let server = Server::start(&config);
    let results = directory.path().join("results.json");
    let address = server.address("smtp");
    let host = address.ip().to_string();
    let port = address.port().to_string();
    assert!(python(&[
        &harness("replay.py"),
        Path::new(&host),
        Path::new(&port),
        &results,
    ]));
    assert!(
        python(&[
            &harness("compare.py"),
            &harness("expected-rust.json"),
            &results
        ]),
        "{}",
        std::fs::read_to_string(&results).unwrap_or_default()
    );
}
