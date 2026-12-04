//! The backup catalog and preparing a restored store.

use crate::tests::{NOW, address, fixture};
use crate::{BackupRun, SnapshotRow};

fn run(state: &str, snapshot: &str) -> BackupRun {
    BackupRun {
        id: 0,
        kind: "backup".to_owned(),
        snapshot: snapshot.to_owned(),
        state: state.to_owned(),
        created: NOW,
        updated: NOW + 5,
        error: String::new(),
    }
}

fn snapshot(id: &str, cutoff: i64) -> SnapshotRow {
    SnapshotRow {
        id: id.to_owned(),
        cutoff,
        observed: cutoff + 5,
        verified: true,
        files: 3,
        missing: 0,
    }
}

#[test]
fn runs_and_snapshots_are_listed_newest_first_and_follow_the_bucket() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    store
        .record_backup(&run("complete", "a"), Some(&snapshot("a", NOW)))
        .expect("first");
    store
        .record_backup(&run("failed", ""), None)
        .expect("failed");
    store
        .record_backup(&run("complete", "b"), Some(&snapshot("b", NOW + 86_400)))
        .expect("second");
    let (snapshots, total) = store.snapshot_page((0, 10)).expect("snapshots");
    assert_eq!(total, 2);
    assert_eq!(snapshots.first().map(|row| row.id.as_str()), Some("b"));
    let (runs, total) = store.backup_run_page((0, 10)).expect("runs");
    assert_eq!(total, 3);
    assert_eq!(runs.get(1).map(|run| run.state.as_str()), Some("failed"));
    store.keep_snapshots(&["b".to_owned()]).expect("keep");
    let (latest, last_run) = store.backup_status().expect("status");
    assert_eq!(latest.map(|row| row.id), Some("b".to_owned()));
    assert_eq!(last_run.map(|run| run.snapshot), Some("b".to_owned()));
    assert_eq!(store.snapshot_page((0, 10)).expect("snapshots").1, 1);
}

#[test]
fn the_run_log_keeps_only_the_newest_runs() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    for _ in 0..crate::backups::KEPT_RUNS + 3 {
        store.record_backup(&run("failed", ""), None).expect("run");
    }
    store
        .record_backup(&run("complete", "a"), Some(&snapshot("a", NOW)))
        .expect("last");
    let (runs, total) = store.backup_run_page((0, 10)).expect("runs");
    assert_eq!(total, crate::backups::KEPT_RUNS);
    assert_eq!(runs.first().map(|run| run.state.as_str()), Some("complete"));
}

#[test]
fn a_restored_store_closes_sign_in_and_renews_every_uidvalidity() {
    let mut fixture = fixture();
    let store = &mut fixture.store;
    let account = store
        .find_account(&address("mail@rsalehin24.me"))
        .expect("find")
        .expect("account");
    let before: Vec<u32> = store
        .folders(account)
        .expect("folders")
        .iter()
        .map(|folder| folder.uidvalidity)
        .collect();
    store.prepare_restored(NOW + 100).expect("prepare");
    let after: Vec<u32> = store
        .folders(account)
        .expect("folders")
        .iter()
        .map(|folder| folder.uidvalidity)
        .collect();
    assert!(before.iter().zip(&after).all(|(old, new)| new > old));
    assert!(!store.admin().expect("admin").initialized);
}
