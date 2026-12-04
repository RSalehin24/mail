//! Monitors and alerts (7.9, D-204): every five minutes the server looks at its disk, its
//! certificate, failed sign-ins, the outbound queue and relay refusals; a changed condition
//! queues one alert mail, sent to the owner through the saved relay with backoff. The same
//! numbers feed `/api/telemetry` and `/api/diagnostics`.

mod checks;
mod host;
mod report;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use mailadmin_net::TlsSource;
use mailadmin_store::{AlertEvent, Event, Store, StoreError};

use self::checks::{BackupFacts, Condition, Facts, WINDOW_SECONDS, conditions};
use self::host::HostProbe;
use crate::http::RequestId;
use crate::relay_desk::RelayDesk;

/// Between two rounds, as the old monitor timer ran.
const ROUND_EVERY: Duration = Duration::from_secs(5 * 60);
/// The first round after start, as the old timer's `OnBootSec`.
const FIRST_ROUND: Duration = Duration::from_secs(2 * 60);
/// The outcome of a round whose checks ran.
const CHECKS_COMPLETED: &str = "checks_completed";
/// Alert mails sent in one round at most.
const DELIVERY_BATCH: usize = 16;
/// The longest wait before an alert mail is tried again.
const BACKOFF_MAX: i64 = 3600;

/// What a monitor works with.
#[derive(Debug, Clone)]
pub struct MonitorParts {
    /// The shared store.
    pub store: Arc<Mutex<Store>>,
    /// The relay alerts go through.
    pub relay: RelayDesk,
    /// The certificate served on 993 and 443.
    pub tls: Arc<TlsSource>,
    /// Where the data lives; its disk is watched.
    pub data_directory: PathBuf,
    /// Whether backups are configured, so their absence is an alert.
    pub backups: bool,
}

/// The monitors, shared by the background task and the routes.
#[derive(Debug, Clone)]
pub struct Monitor(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    store: Arc<Mutex<Store>>,
    relay: RelayDesk,
    tls: Arc<TlsSource>,
    host: HostProbe,
    backups: bool,
    /// When the last round ran and how it ended (`checks_completed` or `failed_or_deferred`).
    last_round: Mutex<Option<(i64, &'static str)>>,
}

impl Monitor {
    /// Monitors over `parts`.
    #[must_use]
    pub fn new(parts: MonitorParts) -> Self {
        Self(Arc::new(Inner {
            store: parts.store,
            relay: parts.relay,
            tls: parts.tls,
            host: HostProbe::new(parts.data_directory),
            backups: parts.backups,
            last_round: Mutex::new(None),
        }))
    }

    /// One round at `now`: look, record what changed, then send the alert mails that are due.
    pub async fn round(&self, now: i64) {
        let monitor = self.clone();
        // The outcome says whether the checks ran, as the old monitor's `checks_completed`;
        // what they found goes out as alerts.
        let outcome = match tokio::task::spawn_blocking(move || monitor.check(now)).await {
            Ok(Ok(())) => CHECKS_COMPLETED,
            Ok(Err(error)) => {
                tracing::error!(component = "monitor", %error, "monitor round failed");
                "failed_or_deferred"
            }
            Err(_) => "failed_or_deferred",
        };
        *lock(&self.0.last_round) = Some((now, outcome));
        self.deliver(now).await;
    }

    /// Records every condition. A full outbox skips that condition, which is looked at again
    /// next round; the others are still recorded.
    fn check(&self, now: i64) -> Result<(), StoreError> {
        // Expiry first and on its own, so a failing check never keeps an archive past its time.
        self.expire_archives(now);
        let facts = self.facts(now)?;
        let mut store = lock(&self.0.store);
        for condition in conditions(&facts) {
            match record(&mut store, condition, now) {
                Err(StoreError::AlertOutboxFull) => {
                    tracing::error!(
                        component = "monitor",
                        alert = condition.name,
                        "alert outbox full"
                    );
                }
                other => other?,
            }
        }
        Ok(())
    }

    /// Deleted mailboxes whose retention is over lose their archive (the old daily timer).
    fn expire_archives(&self, now: i64) {
        match lock(&self.0.store).expire_archives(now) {
            Ok(0) => {}
            Ok(expired) => {
                tracing::info!(
                    component = "recovery",
                    archives = expired,
                    "expired archives removed"
                );
            }
            Err(error) => {
                tracing::error!(component = "recovery", %error, "archive expiry failed");
            }
        }
    }

    fn facts(&self, now: i64) -> Result<Facts, StoreError> {
        let since = now - WINDOW_SECONDS;
        let store = lock(&self.0.store);
        Ok(Facts {
            now,
            disk: self.0.host.disk(),
            certificate_expiry: self.0.tls.expiry(),
            sign_in_failures: store.events_since(Event::SignInFailure, since)?,
            relay_refusals: store.events_since(Event::RelayRefusal, since)?,
            queue: store.queue_health()?,
            backup: if self.0.backups {
                Some(backup_facts(&store)?)
            } else {
                None
            },
        })
    }

    /// Sends the alert mails that are due; a failed one waits `30 * 2^attempts` s, at most 1 h.
    async fn deliver(&self, now: i64) {
        let store = Arc::clone(&self.0.store);
        let due =
            tokio::task::spawn_blocking(move || lock(&store).due_alerts(now, DELIVERY_BATCH)).await;
        let Ok(Ok(due)) = due else {
            tracing::error!(component = "monitor", "alert outbox unreadable");
            return;
        };
        for pending in due {
            let sent = self.0.relay.send_alert(&pending.event, now).await;
            let mut store = lock(&self.0.store);
            let recorded = match &sent {
                Ok(()) => store.alert_delivered(&pending.event.id),
                Err(_) => store.alert_postponed(&pending.event.id, now + backoff(pending.attempts)),
            };
            if let Err(error) = &sent {
                tracing::warn!(component = "monitor", alert = %pending.event.name, %error, "alert mail not sent");
            }
            if let Err(error) = recorded {
                tracing::error!(component = "monitor", %error, "alert outbox not updated");
            }
        }
    }
}

/// The catalog's newest snapshot and run.
fn backup_facts(store: &Store) -> Result<BackupFacts, StoreError> {
    let (snapshot, run) = store.backup_status()?;
    Ok(BackupFacts {
        cutoff: snapshot.as_ref().map(|row| row.cutoff),
        verified: snapshot.is_some_and(|row| row.verified),
        last_run_failed: run.as_ref().is_some_and(|run| run.state != "complete"),
        ran: run.is_some(),
    })
}

/// Records one condition; a change queues an alert mail.
fn record(store: &mut Store, condition: Condition, now: i64) -> Result<(), StoreError> {
    let id = RequestId::generate().ok_or(StoreError::Random)?;
    let event = AlertEvent {
        id: id.as_str().to_owned(),
        name: condition.name.to_owned(),
        condition: condition.condition.to_owned(),
        observed_at: now,
    };
    if store.record_condition(&event, condition.healthy())? {
        tracing::warn!(
            component = "monitor",
            alert = condition.name,
            condition = condition.condition,
            "alert condition changed"
        );
    }
    Ok(())
}

/// `min(3600, 30 * 2^min(attempts, 7))` seconds, as the old alert outbox waited.
fn backoff(attempts: i64) -> i64 {
    let exponent = u32::try_from(attempts.clamp(0, 7)).unwrap_or(7);
    (30 * 2_i64.pow(exponent)).min(BACKOFF_MAX)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs a round two minutes after start and every five minutes after, until `shutdown`.
pub async fn run_monitors(monitor: Monitor, shutdown: impl std::future::Future<Output = ()>) {
    tokio::pin!(shutdown);
    let mut pause = FIRST_ROUND;
    loop {
        tokio::select! {
            () = &mut shutdown => return,
            () = tokio::time::sleep(pause) => {}
        }
        // A round may wait on a slow relay; stopping does not wait for it. An alert mail cut
        // off before it was marked sent goes again next start.
        tokio::select! {
            () = &mut shutdown => return,
            () = monitor.round(crate::http::now()) => {}
        }
        pause = ROUND_EVERY;
    }
}

#[cfg(test)]
mod tests {
    use super::backoff;

    #[test]
    fn backoff_doubles_from_30_seconds_to_an_hour() {
        let waits: Vec<i64> = (0..9).map(backoff).collect();
        assert_eq!(waits, [30, 60, 120, 240, 480, 960, 1920, 3600, 3600]);
    }
}
