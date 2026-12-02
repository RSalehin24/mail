//! The queue on a really full disk (PLAN-TREE 6.7): a small tmpfs mounted in a user namespace
//! (`unshare -rm`, no root needed). Queueing fails as "out of space" and leaves nothing
//! half-done; mail queued before stays whole; taking mail off frees room to queue again.
//!
//! Where user namespaces are not allowed the test says so on stderr and passes without
//! running: it cannot make a full disk there.
#![allow(clippy::expect_used)]

use std::path::Path;
use std::process::Command;

use mailadmin_core::Address;
use mailadmin_store::{NewOutbound, Store};

const WRITER_VARIABLE: &str = "MAILADMIN_QUEUE_FULL_DIRECTORY";
const DONE: &str = "FULL-DISK-CHECKS-PASSED";
const NOW: i64 = 1_764_547_200;
/// The 16 MiB reserve, the database and some mail.
const DISK: &str = "size=24m";

fn message(number: usize) -> Vec<u8> {
    format!("Subject: {number}\r\n\r\n{}", "f".repeat(200_000)).into_bytes()
}

/// Not a real test: runs inside the namespace, on the small disk. Does nothing normally.
#[test]
fn full_disk_writer_process() {
    let Ok(directory) = std::env::var(WRITER_VARIABLE) else {
        return;
    };
    let data = Path::new(&directory).join("data");
    let mut store = Store::open(&data).expect("open");
    store.keep_reserve().expect("reserve");
    assert!(
        data.join("reserve").exists(),
        "the reserve fits on this disk"
    );
    let recipients = [Address::parse("far@example.com").expect("address")];
    let mut queued = Vec::new();
    let failure = loop {
        let bytes = message(queued.len());
        let outbound = NewOutbound {
            bytes: &bytes,
            sender: None,
            recipients: &recipients,
        };
        match store.enqueue(outbound, NOW) {
            Ok(ids) => queued.extend(ids),
            Err(error) => break error,
        }
        assert!(queued.len() < 1000, "the disk never filled");
    };
    assert!(failure.is_out_of_space(), "{failure}");
    assert!(queued.len() > 3, "only {} fitted", queued.len());

    // Exactly what was acknowledged is queued, each message whole.
    let due = store.due_outbound(NOW, usize::MAX).expect("due");
    assert_eq!(due.rows.len(), queued.len());
    for (number, row) in due.rows.iter().enumerate() {
        assert_eq!(
            store.outbound_message(&row.file).expect("read"),
            message(number)
        );
    }
    drop(store);
    let mut store = Store::open(&data).expect("reopen on a full disk");
    let report = store.repair().expect("repair");
    assert!(report.missing_files.is_empty(), "{report:?}");

    // Taking mail off works on the full disk (it gives up the reserve) and makes room again.
    for id in queued.iter().take(4) {
        store.dequeue(*id).expect("dequeue on a full disk");
    }
    let bytes = message(0);
    let outbound = NewOutbound {
        bytes: &bytes,
        sender: None,
        recipients: &recipients,
    };
    store.enqueue(outbound, NOW).expect("room again");
    println!("{DONE}");
}

#[test]
fn queueing_on_a_full_disk_fails_cleanly() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let mount = directory.path();
    let own = std::env::current_exe().expect("own executable");
    let script = format!(
        "mount -t tmpfs -o {DISK} tmpfs \"$1\" || exit 77; \
         exec \"$2\" --exact full_disk_writer_process --nocapture --test-threads=1"
    );
    let output = Command::new("unshare")
        .args(["-rm", "sh", "-c", &script, "sh"])
        .arg(mount)
        .arg(&own)
        .env(WRITER_VARIABLE, mount)
        .output();
    let Ok(output) = output else {
        eprintln!("SKIPPED: unshare is not available, no full disk can be made");
        return;
    };
    let stderr = String::from_utf8_lossy(&output.stderr);
    let no_namespace = output.status.code() == Some(1) && stderr.starts_with("unshare:");
    if output.status.code() == Some(77) || no_namespace {
        eprintln!("SKIPPED: user namespaces are not allowed here: {stderr}");
        return;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains(DONE),
        "{stdout}\n{stderr}"
    );
}
