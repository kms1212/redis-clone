use std::time::{Duration, Instant};

/// The unit an expire argument is written in: `EX` and `EXPIRE` take seconds, `PX` milliseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum TimeUnit {
    Seconds,
    Milliseconds,
}

/// The moment something runs out: a key's expiry (EXPIRE, SET EX) or a client's wait
/// (BLPOP). Every rule about "has this moment passed?" lives here.
///
/// `Ord` sorts deadlines earliest first, which is what lets the store keep them in a
/// `BTreeSet` and find every expired key by looking only at the front.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Deadline(Instant);

impl Deadline {
    /// `amount` units after `now`. Zero or negative gives `now`, a deadline that has already
    /// passed. `None` when the result cannot be represented; callers reply "invalid expire time".
    pub(crate) fn after(amount: i64, unit: TimeUnit, now: Instant) -> Option<Self> {
        let millis = match unit {
            TimeUnit::Seconds => amount.checked_mul(1000)?,
            TimeUnit::Milliseconds => amount,
        };
        // A negative amount does not fit in u64: that is the "already passed" case.
        let Ok(millis) = u64::try_from(millis) else {
            return Some(Self(now));
        };
        now.checked_add(Duration::from_millis(millis)).map(Self)
    }

    /// Reaching the deadline exactly counts as passed.
    pub(crate) fn is_passed(self, now: Instant) -> bool {
        self.0 <= now
    }

    /// The moment itself, for a timer that sleeps until it.
    pub(crate) fn instant(self) -> Instant {
        self.0
    }

    /// Time left until the deadline, zero once it has passed.
    pub(crate) fn remaining(self, now: Instant) -> Duration {
        self.0.saturating_duration_since(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn after_counts_in_the_given_unit() {
        let now = Instant::now();
        let ten_seconds = Deadline::after(10, TimeUnit::Seconds, now).unwrap();
        let ten_millis = Deadline::after(10, TimeUnit::Milliseconds, now).unwrap();
        assert_eq!(ten_seconds.remaining(now), Duration::from_secs(10));
        assert_eq!(ten_millis.remaining(now), Duration::from_millis(10));
    }

    #[test]
    fn deadline_is_passed_from_the_exact_moment() {
        let now = Instant::now();
        let deadline = Deadline::after(10, TimeUnit::Seconds, now).unwrap();
        assert!(!deadline.is_passed(now + Duration::from_millis(9_999)));
        assert!(deadline.is_passed(now + Duration::from_secs(10)));
        assert_eq!(
            deadline.remaining(now + Duration::from_secs(11)),
            Duration::ZERO
        );
    }

    #[test]
    fn zero_or_negative_amount_has_already_passed() {
        let now = Instant::now();
        for amount in [0, -1, i64::MIN / 1000] {
            let deadline = Deadline::after(amount, TimeUnit::Seconds, now).unwrap();
            assert!(deadline.is_passed(now), "{amount}");
        }
    }

    #[test]
    fn seconds_that_overflow_as_milliseconds_are_rejected() {
        let now = Instant::now();
        assert_eq!(Deadline::after(i64::MAX, TimeUnit::Seconds, now), None);
        assert_eq!(Deadline::after(i64::MIN, TimeUnit::Seconds, now), None);
        // The largest value real Redis still accepts for EX / EXPIRE.
        assert!(Deadline::after(9_000_000_000_000_000, TimeUnit::Seconds, now).is_some());
    }
}
