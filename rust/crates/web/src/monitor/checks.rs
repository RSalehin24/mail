//! The alert conditions (00-INVENTORY 8.2, 07 section 3.7, D-204), from facts gathered by the
//! monitor round. Pure, so every limit is tested without a server.

use mailadmin_store::QueueHealth;

use super::host::Disk;

/// The condition every alert returns to.
pub(crate) const RECOVERED: &str = "recovered";
/// Free space below a fifth of the disk is "above 80% used" (07 section 3.7).
const DISK_FREE_DIVISOR: u64 = 5;
/// Fewer free inodes than this is low (the old monitor's floor).
pub(crate) const INODE_FREE_MINIMUM: u64 = 10_000;
const DAY: i64 = 86_400;
const CERTIFICATE_WARNING_DAYS: i64 = 21;
const CERTIFICATE_CRITICAL_DAYS: i64 = 7;
/// The window failed sign-ins and relay refusals are counted over: as long as the store keeps
/// them.
pub(crate) const WINDOW_SECONDS: i64 = mailadmin_store::EVENT_RETENTION_SECONDS;
const SIGN_IN_FAILURE_LIMIT: i64 = 20;
const QUEUE_WAITING_LIMIT: i64 = 100;
const QUEUE_AGE_LIMIT: i64 = 3600;

/// What a monitor round found.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Facts {
    /// Unix time of the round.
    pub(crate) now: i64,
    /// The data directory's disk, if it could be read.
    pub(crate) disk: Option<Disk>,
    /// When the served certificate expires, if it could be read.
    pub(crate) certificate_expiry: Option<i64>,
    /// Failed sign-ins in the window.
    pub(crate) sign_in_failures: i64,
    /// Relay refusals in the window.
    pub(crate) relay_refusals: i64,
    /// The outbound queue.
    pub(crate) queue: QueueHealth,
}

/// One alert's condition now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Condition {
    /// The alert's name, as the old alerts had it.
    pub(crate) name: &'static str,
    /// Its condition.
    pub(crate) condition: &'static str,
}

impl Condition {
    /// Whether nothing needs the owner.
    pub(crate) fn healthy(self) -> bool {
        self.condition == RECOVERED
    }
}

/// The bytes below which the disk is low.
pub(crate) const fn disk_free_minimum(disk: Disk) -> u64 {
    disk.total / DISK_FREE_DIVISOR
}

/// Every alert's condition. The disk alert is left out when the disk cannot be read.
pub(crate) fn conditions(facts: &Facts) -> Vec<Condition> {
    let certificate = certificate(facts.certificate_expiry, facts.now);
    let mut found: Vec<Condition> = facts.disk.map(capacity).into_iter().collect();
    found.extend([
        // One certificate serves IMAP and HTTPS; both old alert names stay.
        Condition {
            name: "external_tls_993",
            condition: certificate,
        },
        Condition {
            name: "external_tls_443",
            condition: certificate,
        },
        over_limit(
            "sign_in_failures",
            facts.sign_in_failures >= SIGN_IN_FAILURE_LIMIT,
            "repeated",
        ),
        over_limit("outbound_queue", queue_stuck(facts), "growing"),
        over_limit("relay_refusal", facts.relay_refusals > 0, "refused"),
    ]);
    found
}

fn capacity(disk: Disk) -> Condition {
    let low = disk.free < disk_free_minimum(disk) || disk.inodes_free < INODE_FREE_MINIMUM;
    over_limit("host_capacity", low, "low")
}

/// `critical_7_days`, `warning_21_days`, `recovered`, or `unknown` without a certificate.
fn certificate(expiry: Option<i64>, now: i64) -> &'static str {
    match expiry.map(|expiry| expiry - now) {
        None => "unknown",
        Some(left) if left <= CERTIFICATE_CRITICAL_DAYS * DAY => "critical_7_days",
        Some(left) if left <= CERTIFICATE_WARNING_DAYS * DAY => "warning_21_days",
        Some(_) => RECOVERED,
    }
}

fn queue_stuck(facts: &Facts) -> bool {
    let too_old = facts
        .queue
        .oldest
        .is_some_and(|oldest| facts.now - oldest > QUEUE_AGE_LIMIT);
    facts.queue.waiting >= QUEUE_WAITING_LIMIT || too_old
}

const fn over_limit(name: &'static str, over: bool, condition: &'static str) -> Condition {
    Condition {
        name,
        condition: if over { condition } else { RECOVERED },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const ROOMY: Disk = Disk {
        free: 50,
        total: 100,
        used: 50,
        reserved: 0,
        inodes_free: 20_000,
    };

    fn healthy() -> Facts {
        Facts {
            now: NOW,
            disk: Some(ROOMY),
            certificate_expiry: Some(NOW + 60 * DAY),
            sign_in_failures: 0,
            relay_refusals: 0,
            queue: QueueHealth {
                waiting: 0,
                oldest: None,
            },
        }
    }

    fn condition_of(facts: &Facts, name: &str) -> Option<&'static str> {
        conditions(facts)
            .into_iter()
            .find(|found| found.name == name)
            .map(|found| found.condition)
    }

    #[test]
    fn a_healthy_server_has_every_alert_recovered() {
        let all = conditions(&healthy());
        assert_eq!(all.len(), 6);
        assert!(all.iter().all(|condition| condition.healthy()));
    }

    #[test]
    fn the_disk_is_low_above_80_percent_or_under_10000_inodes() {
        let mut facts = healthy();
        facts.disk = Some(Disk { free: 20, ..ROOMY });
        assert_eq!(condition_of(&facts, "host_capacity"), Some(RECOVERED));
        facts.disk = Some(Disk { free: 19, ..ROOMY });
        assert_eq!(condition_of(&facts, "host_capacity"), Some("low"));
        facts.disk = Some(Disk {
            inodes_free: 9_999,
            ..ROOMY
        });
        assert_eq!(condition_of(&facts, "host_capacity"), Some("low"));
        facts.disk = None;
        assert_eq!(condition_of(&facts, "host_capacity"), None);
    }

    #[test]
    fn the_certificate_warns_at_21_days_and_is_critical_at_7() {
        let mut facts = healthy();
        for (left, expected) in [
            (22 * DAY, RECOVERED),
            (21 * DAY, "warning_21_days"),
            (8 * DAY, "warning_21_days"),
            (7 * DAY, "critical_7_days"),
            (-DAY, "critical_7_days"),
        ] {
            facts.certificate_expiry = Some(NOW + left);
            assert_eq!(condition_of(&facts, "external_tls_993"), Some(expected));
            assert_eq!(condition_of(&facts, "external_tls_443"), Some(expected));
        }
        facts.certificate_expiry = None;
        assert_eq!(condition_of(&facts, "external_tls_443"), Some("unknown"));
    }

    #[test]
    fn sign_in_failures_queue_and_relay_have_their_limits() {
        let mut facts = healthy();
        facts.sign_in_failures = 19;
        assert_eq!(condition_of(&facts, "sign_in_failures"), Some(RECOVERED));
        facts.sign_in_failures = 20;
        assert_eq!(condition_of(&facts, "sign_in_failures"), Some("repeated"));
        facts.queue = QueueHealth {
            waiting: 99,
            oldest: Some(NOW - 3600),
        };
        assert_eq!(condition_of(&facts, "outbound_queue"), Some(RECOVERED));
        facts.queue.waiting = 100;
        assert_eq!(condition_of(&facts, "outbound_queue"), Some("growing"));
        facts.queue = QueueHealth {
            waiting: 1,
            oldest: Some(NOW - 3601),
        };
        assert_eq!(condition_of(&facts, "outbound_queue"), Some("growing"));
        facts.relay_refusals = 1;
        assert_eq!(condition_of(&facts, "relay_refusal"), Some("refused"));
    }
}
