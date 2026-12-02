//! When a recipient whose delivery failed is tried again.

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;

/// How long a message stays queued before it is bounced: 4 days.
pub const LIFETIME: i64 = 4 * 24 * HOUR;

/// The waits after the first, second, ... failed attempt; every later one waits the last.
const WAITS: [i64; 7] = [
    MINUTE,
    5 * MINUTE,
    15 * MINUTE,
    HOUR,
    3 * HOUR,
    6 * HOUR,
    12 * HOUR,
];

/// When to try again after `failed` attempts (this one included) of a message queued at
/// `created`, or `None` once its lifetime is over and it is bounced. The last attempt falls
/// at the end of the lifetime rather than past it.
#[must_use]
pub fn next_attempt(failed: u32, created: i64, now: i64) -> Option<i64> {
    let expiry = created.saturating_add(LIFETIME);
    if now >= expiry {
        return None;
    }
    let index = usize::try_from(failed.max(1) - 1).unwrap_or(usize::MAX);
    let wait = WAITS.get(index).or(WAITS.last()).copied().unwrap_or(HOUR);
    Some(now.saturating_add(wait).min(expiry))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CREATED: i64 = 1_764_547_200;

    #[test]
    fn the_waits_of_the_schedule() {
        let mut now = CREATED;
        let mut waits = Vec::new();
        for failed in 1..=9 {
            let next = next_attempt(failed, CREATED, now).expect("still queued");
            waits.push(next - now);
            now = next;
        }
        assert_eq!(
            waits,
            [
                MINUTE,
                5 * MINUTE,
                15 * MINUTE,
                HOUR,
                3 * HOUR,
                6 * HOUR,
                12 * HOUR,
                12 * HOUR,
                12 * HOUR
            ]
        );
    }

    #[test]
    fn the_last_attempt_is_at_four_days_and_then_it_is_given_up() {
        let almost = CREATED + LIFETIME - MINUTE;
        assert_eq!(next_attempt(12, CREATED, almost), Some(CREATED + LIFETIME));
        assert_eq!(next_attempt(13, CREATED, CREATED + LIFETIME), None);
        assert_eq!(next_attempt(1, CREATED, CREATED + LIFETIME + 1), None);
    }

    #[test]
    fn odd_inputs_stay_in_range() {
        assert_eq!(next_attempt(0, CREATED, CREATED), Some(CREATED + MINUTE));
        assert_eq!(
            next_attempt(u32::MAX, CREATED, CREATED),
            Some(CREATED + 12 * HOUR)
        );
        assert_eq!(next_attempt(1, i64::MAX, i64::MAX - 1), Some(i64::MAX));
    }
}
