use std::time::Instant;

use super::{CommandSpec, wrong_args_reply};
use crate::{reply::Reply, store::Store};

pub(crate) struct Ttl {
    key: Vec<u8>,
}

impl CommandSpec for Ttl {
    const NAME: &'static [u8] = b"TTL";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, Reply> {
        let mut args = args.into_iter();
        match (args.next(), args.next()) {
            (Some(key), None) => Ok(Self { key }),
            _ => Err(wrong_args_reply(Self::NAME)),
        }
    }

    /// Seconds left, -1 for a key without a deadline, -2 for a missing key.
    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        Ok(match store.deadline(&self.key, now) {
            None => Reply::Integer(-2),
            Some(None) => Reply::Integer(-1),
            Some(Some(deadline)) => {
                // Rounded to the nearest second like real Redis, so `EXPIRE k 100` followed
                // at once by `TTL k` gives 100, not 99.
                let seconds = (deadline.remaining(now).as_millis() + 500) / 1000;
                // Always fits: a deadline is at most i64::MAX milliseconds away.
                Reply::Integer(i64::try_from(seconds).unwrap_or(i64::MAX))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::{
        command::{reply_at, reply_for},
        reply::Reply,
        store::Store,
    };

    #[test]
    fn ttl_distinguishes_missing_permanent_and_expiring_keys() {
        let now = Instant::now();
        let mut store = Store::default();
        assert_eq!(reply_at(&mut store, now, &[b"TTL", b"k"]), Reply::Integer(-2));
        reply_at(&mut store, now, &[b"SET", b"k", b"v"]);
        assert_eq!(reply_at(&mut store, now, &[b"TTL", b"k"]), Reply::Integer(-1));
        reply_at(&mut store, now, &[b"EXPIRE", b"k", b"100"]);
        assert_eq!(reply_at(&mut store, now, &[b"TTL", b"k"]), Reply::Integer(100));
    }

    #[test]
    fn ttl_rounds_to_the_nearest_second() {
        let now = Instant::now();
        let mut store = Store::default();
        reply_at(&mut store, now, &[b"SET", b"k", b"v"]);
        reply_at(&mut store, now, &[b"EXPIRE", b"k", b"10"]);
        let at = |millis| now + Duration::from_millis(millis);
        // 9.5 s left rounds up, 9.499 s rounds down, 1 ms left still shows 0.
        assert_eq!(reply_at(&mut store, at(500), &[b"TTL", b"k"]), Reply::Integer(10));
        assert_eq!(reply_at(&mut store, at(501), &[b"TTL", b"k"]), Reply::Integer(9));
        assert_eq!(reply_at(&mut store, at(9_999), &[b"TTL", b"k"]), Reply::Integer(0));
        assert_eq!(reply_at(&mut store, at(10_000), &[b"TTL", b"k"]), Reply::Integer(-2));
    }

    #[test]
    fn ttl_needs_exactly_one_key() {
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'ttl' command".to_vec());
        assert_eq!(reply_for(&[b"TTL"]), wrong);
        assert_eq!(reply_for(&[b"TTL", b"a", b"b"]), wrong);
    }
}
