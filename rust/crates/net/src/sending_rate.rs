//! How much one account may submit (03-PROTOCOLS section 8, D-181): 100 recipients an hour
//! and 500 a day, so that one message to many cannot spend the relay's daily allowance.

use std::collections::{HashMap, VecDeque};

const HOUR: i64 = 60 * 60;
const DAY: i64 = 24 * HOUR;

/// Recipients per hour and per day.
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

/// When each account sent, and to how many, for the last day. Kept in memory: a restart
/// forgets it.
#[derive(Debug, Default)]
pub(crate) struct SendingRate {
    limits: RateLimits,
    sent: HashMap<String, VecDeque<(i64, usize)>>,
}

impl SendingRate {
    pub(crate) fn new(limits: RateLimits) -> Self {
        Self {
            limits,
            sent: HashMap::new(),
        }
    }

    /// Whether `account` may send to `recipients` more at `now`.
    fn allows(&mut self, account: &str, now: i64, recipients: usize) -> bool {
        let times = self.sent.entry(account.to_owned()).or_default();
        while times.front().is_some_and(|&(time, _)| time <= now - DAY) {
            times.pop_front();
        }
        let day: usize = times.iter().map(|&(_, count)| count).sum();
        let hour: usize = times
            .iter()
            .filter(|&&(time, _)| time > now - HOUR)
            .map(|&(_, count)| count)
            .sum();
        day + recipients <= self.limits.daily && hour + recipients <= self.limits.hourly
    }

    /// Takes slots for one message to `recipients` if `account` may send it: checked and
    /// counted at once, so connections that finish together cannot all pass.
    pub(crate) fn take(&mut self, account: &str, now: i64, recipients: usize) -> bool {
        let allowed = self.allows(account, now, recipients);
        if allowed {
            self.sent
                .entry(account.to_owned())
                .or_default()
                .push_back((now, recipients));
        }
        allowed
    }

    /// Gives back the slots of a message that was not stored after all.
    pub(crate) fn give_back(&mut self, account: &str, now: i64, recipients: usize) {
        if let Some(times) = self.sent.get_mut(account)
            && let Some(at) = times.iter().rposition(|&entry| entry == (now, recipients))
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
    fn hourly_and_daily_limits_count_recipients() {
        let mut rate = SendingRate::new(RateLimits {
            hourly: 4,
            daily: 6,
        });
        assert!(rate.take("a", NOW, 3));
        assert!(!rate.take("a", NOW + 1, 2), "five in an hour");
        assert!(rate.take("a", NOW + 1, 1));
        assert!(rate.take("b", NOW + 2, 4), "accounts are counted apart");
        rate.give_back("b", NOW + 2, 4);
        assert!(
            rate.take("b", NOW + 3, 4),
            "slots given back are free again"
        );
        assert!(rate.take("a", NOW + HOUR + 1, 2));
        assert!(!rate.take("a", NOW + 2 * HOUR, 1), "seven in a day");
        assert!(rate.take("a", NOW + DAY + 1, 4), "the oldest have aged out");
        assert!(!rate.take("c", NOW, 7), "one message over the daily limit");
    }
}
