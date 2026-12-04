//! When backups run (00-INVENTORY part B 5.1): daily at 03:00 Asia/Dhaka (21:00 UTC), and soon
//! after start when the last snapshot is more than a day old (the old timer's `Persistent`).
//! Every run is recorded for `GET /api/backups` and the backup alert.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::engine::unix_now;

use mailadmin_store::{BackupRun, SnapshotRow, Store};

use crate::{BackupError, BackupReport, Engine};

const DAY: i64 = 86_400;
/// 03:00 in Dhaka (UTC+6).
const RUN_AT_UTC_SECONDS: i64 = 21 * 3600;
/// A missed day is caught up this long after start, when the server has settled.
const CATCH_UP_AFTER: i64 = 10 * 60;
/// After a failed run the next waits at least this long: each run costs a key derivation and a
/// full database copy, too much to repeat every 10 min on the small VM.
const RETRY_AFTER: i64 = 3600;

/// Runs backups until `shutdown`; a run cut off by shutdown is simply not recorded.
pub async fn run_backups(
    engine: Engine,
    store: Arc<Mutex<Store>>,
    shutdown: impl std::future::Future<Output = ()>,
) {
    tokio::pin!(shutdown);
    let mut failed_at = None;
    loop {
        let now = unix_now();
        let wait = not_before_retry(next_run(now, last_cutoff(&store)), failed_at) - now;
        let pause = Duration::from_secs(u64::try_from(wait).unwrap_or(0));
        tokio::select! {
            () = &mut shutdown => return,
            () = tokio::time::sleep(pause) => {}
        }
        tokio::select! {
            () = &mut shutdown => return,
            outcome = back_up_and_record(&engine, &store, unix_now()) => {
                failed_at = outcome.is_err().then(unix_now);
            }
        }
    }
}

/// One run, recorded whatever its outcome; the outcome is logged too.
pub async fn back_up_and_record(
    engine: &Engine,
    store: &Arc<Mutex<Store>>,
    now: i64,
) -> Result<BackupReport, BackupError> {
    let outcome = engine.back_up(now).await;
    let kept = match &outcome {
        Ok(_) => engine.snapshot_ids().await.ok(),
        Err(_) => None,
    };
    let finished = unix_now();
    let run = BackupRun {
        id: 0,
        kind: "backup".to_owned(),
        snapshot: outcome
            .as_ref()
            .map(|report| report.snapshot.clone())
            .unwrap_or_default(),
        state: if outcome.is_ok() {
            "complete"
        } else {
            "failed"
        }
        .to_owned(),
        created: now,
        updated: finished,
        error: outcome
            .as_ref()
            .err()
            .map(ToString::to_string)
            .unwrap_or_default(),
    };
    let snapshot = outcome.as_ref().ok().map(|report| SnapshotRow {
        id: report.snapshot.clone(),
        cutoff: now,
        observed: finished,
        verified: report.verified,
        files: i64::try_from(report.files).unwrap_or(i64::MAX),
        missing: i64::try_from(report.missing).unwrap_or(i64::MAX),
    });
    record(store, (&run, snapshot.as_ref()), kept.as_deref());
    match &outcome {
        Ok(report) => tracing::info!(component = "backup", snapshot = %report.snapshot,
            uploaded = report.uploaded_objects, verified = report.verified, "backup complete"),
        Err(error) => tracing::error!(component = "backup", %error, "backup failed"),
    }
    outcome
}

fn record(
    store: &Arc<Mutex<Store>>,
    (run, snapshot): (&BackupRun, Option<&SnapshotRow>),
    kept: Option<&[String]>,
) {
    let mut store = store.lock().unwrap_or_else(PoisonError::into_inner);
    let recorded = store
        .record_backup(run, snapshot)
        .and_then(|()| kept.map_or(Ok(()), |kept| store.keep_snapshots(kept)));
    if let Err(error) = recorded {
        tracing::error!(component = "backup", %error, "backup run not recorded");
    }
}

fn last_cutoff(store: &Arc<Mutex<Store>>) -> Option<i64> {
    let store = store.lock().unwrap_or_else(PoisonError::into_inner);
    store
        .backup_status()
        .ok()
        .and_then(|(snapshot, _)| snapshot.map(|row| row.cutoff))
}

/// The next run: soon after start if the last snapshot is over a day old, else 21:00 UTC.
fn next_run(now: i64, last: Option<i64>) -> i64 {
    if last.is_none_or(|cutoff| now - cutoff > DAY) {
        return now + CATCH_UP_AFTER;
    }
    let today = now.div_euclid(DAY) * DAY + RUN_AT_UTC_SECONDS;
    if today > now { today } else { today + DAY }
}

/// `next`, or later when a run failed less than `RETRY_AFTER` ago.
fn not_before_retry(next: i64, failed_at: Option<i64>) -> i64 {
    failed_at.map_or(next, |failed| next.max(failed + RETRY_AFTER))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_run_is_retried_after_an_hour_not_ten_minutes() {
        let catch_up = next_run(MIDNIGHT, Some(MIDNIGHT - 2 * DAY));
        assert_eq!(catch_up, MIDNIGHT + CATCH_UP_AFTER);
        assert_eq!(not_before_retry(catch_up, None), catch_up);
        assert_eq!(
            not_before_retry(catch_up, Some(MIDNIGHT)),
            MIDNIGHT + RETRY_AFTER
        );
        let tonight = MIDNIGHT + 21 * 3600;
        assert_eq!(not_before_retry(tonight, Some(MIDNIGHT)), tonight);
    }

    const MIDNIGHT: i64 = 1_796_342_400; // 2026-12-03 00:00 UTC

    #[test]
    fn runs_at_three_in_dhaka_or_catches_up_after_a_missed_day() {
        let recent = Some(MIDNIGHT - 3600);
        assert_eq!(next_run(MIDNIGHT, recent), MIDNIGHT + 21 * 3600);
        let evening = MIDNIGHT + 22 * 3600;
        assert_eq!(
            next_run(evening, Some(MIDNIGHT + 21 * 3600)),
            MIDNIGHT + DAY + 21 * 3600
        );
        assert_eq!(next_run(MIDNIGHT, None), MIDNIGHT + CATCH_UP_AFTER);
        assert_eq!(
            next_run(MIDNIGHT, Some(MIDNIGHT - 2 * DAY)),
            MIDNIGHT + CATCH_UP_AFTER
        );
    }
}
