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
    fn allows(&mut self, account: &str, now: i64) -> bool {
        let Some(times) = self.sent.get_mut(account) else {
            return self.limits.hourly > 0 && self.limits.daily > 0;
        };
        while times.front().is_some_and(|&time| time <= now - DAY) {
            times.pop_front();
        }
        let last_hour = times.iter().filter(|&&time| time > now - HOUR).count();
        times.len() < self.limits.daily && last_hour < self.limits.hourly
    }

    /// Takes a slot for one message if `account` may send it: checked and counted at once, so
    /// connections that finish together cannot all pass.
    pub(crate) fn take(&mut self, account: &str, now: i64) -> bool {
        let allowed = self.allows(account, now);
        if allowed {
            self.sent
                .entry(account.to_owned())
                .or_default()
                .push_back(now);
        }
        allowed
    }

    /// Gives back the slot of a message that was not stored after all.
    pub(crate) fn give_back(&mut self, account: &str, now: i64) {
        if let Some(times) = self.sent.get_mut(account)
            && let Some(at) = times.iter().rposition(|&time| time == now)
        {
            times.remove(at);
        }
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
        assert!(rate.take("a", NOW));
        assert!(rate.take("a", NOW + 1));
        assert!(!rate.take("a", NOW + 2));
        assert!(rate.take("b", NOW + 2), "accounts are counted apart");
        rate.give_back("b", NOW + 2);
        assert!(rate.take("b", NOW + 3), "a slot given back is free again");
        assert!(rate.take("a", NOW + HOUR + 1));
        assert!(!rate.take("a", NOW + 2 * HOUR), "three in a day");
        assert!(rate.take("a", NOW + DAY + 1), "the oldest has aged out");
    }
}
