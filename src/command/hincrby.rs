use std::time::Instant;

use super::{CommandSpec, not_integer_reply, overflow_reply, arity_error, ParseError};
use crate::{
    integer::Integer,
    reply::Reply,
    store::{Store, Update},
    value::Hash,
};

/// `HINCRBY key field increment`
pub(crate) struct HIncrBy {
    key: Vec<u8>,
    field: Vec<u8>,
    delta: Integer,
}

impl CommandSpec for HIncrBy {
    const NAME: &'static [u8] = b"HINCRBY";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let mut args = args.into_iter();
        let (Some(key), Some(field), Some(delta), None) =
            (args.next(), args.next(), args.next(), args.next())
        else {
            return Err(arity_error(Self::NAME));
        };
        // Parsed here, before the key is looked at: a bad increment is reported even when
        // the key holds another type, as in real Redis.
        let delta = Integer::parse(&delta).ok_or_else(not_integer_reply)?;
        Ok(Self { key, field, delta })
    }

    /// Adds the increment to the integer in `field` and replies with the result. A missing
    /// key or field counts as 0, like INCRBY's missing key.
    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        let result = store.update_hash(self.key, now, |hash| {
            let result = increment(hash, self.field, self.delta);
            Update::changed_if(result.is_ok(), result)
        });
        // Two layers: the outer `?` is a key of another type, the inner one a field that
        // cannot be incremented. Either way the hash is left as it was.
        Ok(Reply::Integer(result??.get()))
    }
}

/// Adds `delta` to the integer in `field` (0 if missing) and returns the sum. On failure,
/// leaves `field` as it was.
fn increment(hash: &mut Hash, field: Vec<u8>, delta: Integer) -> Result<Integer, Reply> {
    let current = match hash.get(&field) {
        None => Integer::from(0),
        // Not `not_integer_reply`: real Redis words it differently for a stored value.
        Some(bytes) => Integer::parse(&bytes)
            .ok_or_else(|| Reply::Error(b"ERR hash value is not an integer".to_vec()))?,
    };
    let result = current.checked_add(delta).ok_or_else(overflow_reply)?;
    hash.set(field, result.to_bytes());
    Ok(result)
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
    fn hincrby_starts_a_missing_key_and_field_at_zero_and_stores_text() {
        let mut store = Store::default();
        assert_eq!(
            reply_in(&mut store, &[b"HINCRBY", b"h", b"f", b"5"]),
            Reply::Integer(5)
        );
        assert_eq!(
            reply_in(&mut store, &[b"hincrby", b"h", b"f", b"-8"]),
            Reply::Integer(-3)
        );
        assert_eq!(
            reply_in(&mut store, &[b"HGET", b"h", b"f"]),
            Reply::Bulk(b"-3".to_vec())
        );
    }

    #[test]
    fn hincrby_refuses_a_stored_value_that_is_not_an_integer() {
        let mut store = Store::default();
        let refused = Reply::Error(b"ERR hash value is not an integer".to_vec());
        // difftest cannot send an empty value, so it is checked here.
        for value in [&b"abc"[..], b"05", b"", b" 1"] {
            reply_in(&mut store, &[b"HSET", b"h", b"f", value]);
            assert_eq!(reply_in(&mut store, &[b"HINCRBY", b"h", b"f", b"1"]), refused);
            assert_eq!(
                reply_in(&mut store, &[b"HGET", b"h", b"f"]),
                Reply::Bulk(value.to_vec())
            );
        }
    }

    #[test]
    fn hincrby_checks_the_increment_before_the_type_of_the_key() {
        let mut store = Store::default();
        let not_integer = Reply::Error(b"ERR value is not an integer or out of range".to_vec());
        reply_in(&mut store, &[b"SET", b"s", b"v"]);
        assert_eq!(reply_in(&mut store, &[b"HINCRBY", b"s", b"f", b"x"]), not_integer);
        assert_eq!(
            reply_in(&mut store, &[b"HINCRBY", b"s", b"f", b"1"]),
            Reply::Error(
                b"WRONGTYPE Operation against a key holding the wrong kind of value".to_vec()
            )
        );
        assert_eq!(reply_in(&mut store, &[b"HINCRBY", b"new", b"f", b"05"]), not_integer);
        assert_eq!(reply_in(&mut store, &[b"EXISTS", b"new"]), Reply::Integer(0));
    }

    #[test]
    fn hincrby_refuses_to_overflow_and_leaves_the_value() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"HSET", b"h", b"f", b"9223372036854775807"]);
        assert_eq!(
            reply_in(&mut store, &[b"HINCRBY", b"h", b"f", b"1"]),
            Reply::Error(b"ERR increment or decrement would overflow".to_vec())
        );
        assert_eq!(
            reply_in(&mut store, &[b"HINCRBY", b"h", b"f", b"0"]),
            Reply::Integer(i64::MAX)
        );
    }

    #[test]
    fn hincrby_keeps_the_deadline() {
        let now = Instant::now();
        let mut store = Store::default();
        reply_at(&mut store, now, &[b"HINCRBY", b"h", b"f", b"1"]);
        reply_at(&mut store, now, &[b"EXPIRE", b"h", b"100"]);
        reply_at(&mut store, now, &[b"HINCRBY", b"h", b"f", b"1"]);
        assert_eq!(reply_at(&mut store, now, &[b"TTL", b"h"]), Reply::Integer(100));
        let later = now + Duration::from_secs(100);
        assert_eq!(
            reply_at(&mut store, later, &[b"HINCRBY", b"h", b"f", b"1"]),
            Reply::Integer(1)
        );
    }

    #[test]
    fn hincrby_needs_a_key_a_field_and_an_increment() {
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'hincrby' command".to_vec());
        assert_eq!(reply_for(&[b"HINCRBY", b"h", b"f"]), wrong);
        assert_eq!(reply_for(&[b"HINCRBY", b"h", b"f", b"1", b"2"]), wrong);
    }
}
