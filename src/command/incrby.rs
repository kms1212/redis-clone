use std::time::Instant;

use super::{CommandSpec, not_integer_reply, overflow_reply, arity_error, ParseError};
use crate::{
    integer::Integer,
    reply::Reply,
    store::Store,
    value::{Str, Value},
};

pub(crate) struct IncrBy {
    key: Vec<u8>,
    delta: Integer,
}

impl CommandSpec for IncrBy {
    const NAME: &'static [u8] = b"INCRBY";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let mut args = args.into_iter();
        let (Some(key), Some(delta), None) = (args.next(), args.next(), args.next()) else {
            return Err(arity_error(Self::NAME));
        };
        let delta = Integer::parse(&delta).ok_or_else(not_integer_reply)?;
        Ok(Self { key, delta })
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        increment(store, self.key, self.delta, now)
    }
}

/// Adds `delta` to the integer stored under `key` and replies with the result. A missing
/// key counts as 0. Reading, adding, and writing all happen within one command, and the
/// store runs one command at a time, so two clients incrementing at once cannot lose an
/// update.
///
/// INCR, DECR, and DECRBY only decide the delta and call this too, as in real Redis.
pub(super) fn increment(
    store: &mut Store,
    key: Vec<u8>,
    delta: Integer,
    now: Instant,
) -> Result<Reply, Reply> {
    let current = match store.get(&key, now) {
        None => Integer::from(0),
        // The Integer is a value of its own, not a view into the store, which ends the
        // borrow of `store` before the write below needs it again.
        Some(value) => value.as_str()?.to_integer().ok_or_else(not_integer_reply)?,
    };
    let result = current.checked_add(delta).ok_or_else(overflow_reply)?;
    store.set_keeping_deadline(key, Value::Str(Str::new(result.to_bytes())), now);
    Ok(Reply::Integer(result.get()))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::{
        command::{reply_at, reply_for, reply_in},
        reply::Reply,
        store::Store,
    };

    #[test]
    fn incrby_starts_a_missing_key_at_zero_and_stores_text() {
        let mut store = Store::default();
        assert_eq!(
            reply_in(&mut store, &[b"INCRBY", b"n", b"10"]),
            Reply::Integer(10)
        );
        assert_eq!(
            reply_in(&mut store, &[b"incrby", b"n", b"-20"]),
            Reply::Integer(-10)
        );
        assert_eq!(
            reply_in(&mut store, &[b"GET", b"n"]),
            Reply::Bulk(b"-10".to_vec())
        );
    }

    #[test]
    fn incrby_keeps_the_deadline_but_an_expired_key_starts_over() {
        let now = Instant::now();
        let mut store = Store::default();
        reply_at(&mut store, now, &[b"SET", b"k", b"5", b"EX", b"100"]);
        assert_eq!(
            reply_at(&mut store, now, &[b"INCRBY", b"k", b"1"]),
            Reply::Integer(6)
        );
        assert_eq!(
            reply_at(&mut store, now, &[b"TTL", b"k"]),
            Reply::Integer(100)
        );

        let later = now + Duration::from_secs(100);
        assert_eq!(
            reply_at(&mut store, later, &[b"INCRBY", b"k", b"1"]),
            Reply::Integer(1)
        );
        assert_eq!(
            reply_at(&mut store, later, &[b"TTL", b"k"]),
            Reply::Integer(-1)
        );
    }

    #[test]
    fn incrby_rejects_values_that_are_not_redis_integers() {
        let mut store = Store::default();
        let not_integer = Reply::Error(b"ERR value is not an integer or out of range".to_vec());
        // difftest cannot send an empty value, so it is checked here.
        for value in [&b"abc"[..], b"05", b"", b"1.5"] {
            reply_in(&mut store, &[b"SET", b"k", value]);
            assert_eq!(reply_in(&mut store, &[b"INCRBY", b"k", b"1"]), not_integer);
            assert_eq!(
                reply_in(&mut store, &[b"GET", b"k"]),
                Reply::Bulk(value.to_vec())
            );
        }
        assert_eq!(
            reply_in(&mut store, &[b"INCRBY", b"new", b"x"]),
            not_integer
        );
        assert_eq!(
            reply_in(&mut store, &[b"EXISTS", b"new"]),
            Reply::Integer(0)
        );
    }

    #[test]
    fn incrby_refuses_to_overflow_and_leaves_the_value() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"SET", b"k", b"9223372036854775807"]);
        assert_eq!(
            reply_in(&mut store, &[b"INCRBY", b"k", b"1"]),
            Reply::Error(b"ERR increment or decrement would overflow".to_vec())
        );
        assert_eq!(
            reply_in(&mut store, &[b"INCRBY", b"k", b"0"]),
            Reply::Integer(i64::MAX)
        );
    }

    #[test]
    fn incrby_needs_a_key_and_an_increment() {
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'incrby' command".to_vec());
        assert_eq!(reply_for(&[b"INCRBY", b"k"]), wrong);
        assert_eq!(reply_for(&[b"INCRBY", b"k", b"1", b"2"]), wrong);
    }
}
