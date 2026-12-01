//! Slowing down password guessing (03-PROTOCOLS section 8): five failures in ten minutes per
//! client address and per account, then a wait that doubles with each further failure, up to
//! an hour. Nothing is ever locked for good, so a stranger cannot shut the owner out.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(10 * 60);
const FREE_FAILURES: u32 = 5;
const FIRST_WAIT: Duration = Duration::from_secs(30);
const LONGEST_WAIT: Duration = Duration::from_secs(60 * 60);
/// Bounds the memory an attacker with many addresses or names can take.
const MOST_ENTRIES: usize = 4_096;

/// What failures are counted against.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Subject {
    /// The client's address.
    Client(IpAddr),
    /// The account named, in lower case.
    Account(String),
}

#[derive(Debug, Clone, Copy)]
struct Record {
    failures: u32,
    last: Instant,
}

impl Record {
    fn wait(&self) -> Duration {
        let Some(extra) = self.failures.checked_sub(FREE_FAILURES) else {
            return Duration::ZERO;
        };
        // 30 s, 1 min, 2 min and so on; the shift is capped well before it could overflow.
        FIRST_WAIT
            .saturating_mul(1 << extra.min(16))
            .min(LONGEST_WAIT)
    }

    /// Whether it still counts: within the window, or still making someone wait.
    fn is_live(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last) < WINDOW.max(self.wait())
    }
}

/// Failure counts. Share one between every place that accepts passwords.
#[derive(Debug, Default)]
pub struct Throttle {
    records: HashMap<Subject, Record>,
}

impl Throttle {
    /// An empty record.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How long before an attempt for these may be tried; `None` if now.
    #[must_use]
    pub fn blocked_for(&self, subjects: &[Subject], now: Instant) -> Option<Duration> {
        subjects
            .iter()
            .filter_map(|subject| self.records.get(subject))
            .filter(|record| record.is_live(now))
            .map(|record| {
                record
                    .wait()
                    .saturating_sub(now.saturating_duration_since(record.last))
            })
            .max()
            .filter(|wait| !wait.is_zero())
    }

    /// Counts a failed attempt against each.
    pub fn failed(&mut self, subjects: &[Subject], now: Instant) {
        for subject in subjects {
            self.make_room(now);
            let record = self.records.entry(subject.clone()).or_insert(Record {
                failures: 0,
                last: now,
            });
            if !record.is_live(now) {
                record.failures = 0;
            }
            record.failures = record.failures.saturating_add(1);
            record.last = now;
        }
    }

    /// A correct password clears the count of its account; the address keeps its own, or one
    /// known password would let a client go on guessing others.
    pub fn succeeded(&mut self, subjects: &[Subject]) {
        for subject in subjects {
            if matches!(subject, Subject::Account(_)) {
                self.records.remove(subject);
            }
        }
    }

    fn make_room(&mut self, now: Instant) {
        if self.records.len() < MOST_ENTRIES {
            return;
        }
        self.records.retain(|_, record| record.is_live(now));
        if self.records.len() >= MOST_ENTRIES {
            let oldest = self
                .records
                .iter()
                .min_by_key(|(_, record)| record.last)
                .map(|(subject, _)| subject.clone());
            if let Some(oldest) = oldest {
                self.records.remove(&oldest);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(last: u8) -> Subject {
        Subject::Client(IpAddr::from([192, 0, 2, last]))
    }

    fn account() -> Subject {
        Subject::Account("mail@example.org".to_owned())
    }

    fn fail(throttle: &mut Throttle, subjects: &[Subject], times: u32, now: Instant) {
        for _ in 0..times {
            throttle.failed(subjects, now);
        }
    }

    #[test]
    fn five_failures_are_free_and_then_the_wait_doubles_up_to_an_hour() {
        let mut throttle = Throttle::new();
        let now = Instant::now();
        let who = [client(1)];
        fail(&mut throttle, &who, 4, now);
        assert_eq!(throttle.blocked_for(&who, now), None);
        for expected in [30, 60, 120, 240, 480, 960, 1920, 3600, 3600] {
            throttle.failed(&who, now);
            assert_eq!(
                throttle.blocked_for(&who, now),
                Some(Duration::from_secs(expected))
            );
        }
    }

    #[test]
    fn the_wait_runs_out_and_old_failures_are_forgotten() {
        let mut throttle = Throttle::new();
        let now = Instant::now();
        let who = [client(1)];
        fail(&mut throttle, &who, 5, now);
        let later = now + Duration::from_secs(31);
        assert_eq!(throttle.blocked_for(&who, later), None);
        let much_later = now + WINDOW + Duration::from_secs(1);
        throttle.failed(&who, much_later);
        assert_eq!(throttle.blocked_for(&who, much_later), None);
    }

    #[test]
    fn address_and_account_are_each_enough_to_block() {
        let mut throttle = Throttle::new();
        let now = Instant::now();
        fail(&mut throttle, &[client(1), account()], 5, now);
        assert!(throttle.blocked_for(&[client(1)], now).is_some());
        assert!(throttle.blocked_for(&[client(2), account()], now).is_some());
        assert!(throttle.blocked_for(&[client(2)], now).is_none());
        throttle.succeeded(&[client(1), account()]);
        assert!(throttle.blocked_for(&[client(2), account()], now).is_none());
        assert!(throttle.blocked_for(&[client(1)], now).is_some());
    }

    #[test]
    fn the_table_does_not_grow_without_bound() {
        let mut throttle = Throttle::new();
        let now = Instant::now();
        for number in 0..MOST_ENTRIES + 100 {
            throttle.failed(&[Subject::Account(number.to_string())], now);
        }
        assert!(throttle.records.len() <= MOST_ENTRIES);
    }
}
