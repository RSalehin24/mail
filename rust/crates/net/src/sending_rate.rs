//! How much one account may submit (03-PROTOCOLS section 8): 100 messages an hour and 500 a
//! day, below the relay's own 300 a day only when several accounts share it.

use std::collections::{HashMap, VecDeque};

const HOUR: i64 = 60 * 60;
const DAY: i64 = 24 * HOUR;

/// Messages per hour and per day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimits {
    /// In any hour.
    pub hourly: usize,
    /// In any day.
    pub daily: usize,
}

impl Default for RateLimits {
    fn default() -> Self {
        Self {
            hourly: 100,
            daily: 500,
        }
    }
}

/// When each account sent, for the last day. Kept in memory: a restart forgets it.
#[derive(Debug, Default)]
pub(crate) struct SendingRate {
    limits: RateLimits,
    sent: HashMap<String, VecDeque<i64>>,
}

impl SendingRate {
    pub(crate) fn new(limits: RateLimits) -> Self {
        Self {
            limits,
            sent: HashMap::new(),
        }
    }

    /// Whether `account` may send one more message at `now`.
    pub(crate) fn allows(&mut self, account: &str, now: i64) -> bool {
        let Some(times) = self.sent.get_mut(account) else {
            return self.limits.hourly > 0 && self.limits.daily > 0;
        };
        while times.front().is_some_and(|&time| time <= now - DAY) {
            times.pop_front();
        }
        let last_hour = times.iter().filter(|&&time| time > now - HOUR).count();
        times.len() < self.limits.daily && last_hour < self.limits.hourly
    }

    /// Notes a message `account` sent at `now`.
    pub(crate) fn record(&mut self, account: &str, now: i64) {
        self.sent
            .entry(account.to_owned())
            .or_default()
            .push_back(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_764_547_200;

    #[test]
    fn hourly_and_daily_limits() {
        let mut rate = SendingRate::new(RateLimits {
            hourly: 2,
            daily: 3,
        });
        for at in [NOW, NOW + 1] {
            assert!(rate.allows("a", at));
            rate.record("a", at);
        }
        assert!(!rate.allows("a", NOW + 2));
        assert!(rate.allows("b", NOW + 2), "accounts are counted apart");
        assert!(rate.allows("a", NOW + HOUR + 1));
        rate.record("a", NOW + HOUR + 1);
        assert!(!rate.allows("a", NOW + 2 * HOUR), "three in a day");
        assert!(rate.allows("a", NOW + DAY + 1), "the oldest has aged out");
    }
}
