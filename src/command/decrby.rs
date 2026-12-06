use std::time::Instant;

use super::{CommandSpec, incrby::increment, not_integer_reply, arity_error, ParseError};
use crate::{integer::Integer, reply::Reply, store::Store};

/// `DECRBY key decrement`: INCRBY with the decrement's sign flipped.
pub(crate) struct DecrBy {
    key: Vec<u8>,
    /// Already negated, ready to add.
    delta: Integer,
}

impl CommandSpec for DecrBy {
    const NAME: &'static [u8] = b"DECRBY";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let mut args = args.into_iter();
        let (Some(key), Some(decrement), None) = (args.next(), args.next(), args.next()) else {
            return Err(arity_error(Self::NAME));
        };
        let decrement = Integer::parse(&decrement).ok_or_else(not_integer_reply)?;
        // Only i64::MIN cannot be negated. Real Redis refuses it here, before looking at the
        // stored value, and with its own message.
        let delta = decrement
            .checked_neg()
            .ok_or_else(|| Reply::Error(b"ERR decrement would overflow".to_vec()))?;
        Ok(Self { key, delta })
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        increment(store, self.key, self.delta, now)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        command::{reply_for, reply_in},
        reply::Reply,
        store::Store,
    };

    #[test]
    fn decrby_subtracts_the_decrement() {
        let mut store = Store::default();
        assert_eq!(
            reply_in(&mut store, &[b"DECRBY", b"n", b"5"]),
            Reply::Integer(-5)
        );
        assert_eq!(
            reply_in(&mut store, &[b"decrby", b"n", b"-10"]),
            Reply::Integer(5)
        );
    }

    #[test]
    fn decrby_refuses_the_minimum_before_reading_the_value() {
        let mut store = Store::default();
        let refused = Reply::Error(b"ERR decrement would overflow".to_vec());
        // Even a value that is not an integer gets this message, not "not an integer".
        reply_in(&mut store, &[b"SET", b"bad", b"abc"]);
        for key in [&b"bad"[..], b"nokey"] {
            assert_eq!(
                reply_in(&mut store, &[b"DECRBY", key, b"-9223372036854775808"]),
                refused
            );
        }
        assert_eq!(reply_in(&mut store, &[b"EXISTS", b"nokey"]), Reply::Integer(0));
    }

    #[test]
    fn decrby_argument_errors() {
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'decrby' command".to_vec());
        assert_eq!(reply_for(&[b"DECRBY", b"k"]), wrong);
        assert_eq!(reply_for(&[b"DECRBY", b"k", b"1", b"2"]), wrong);
        assert_eq!(
            reply_for(&[b"DECRBY", b"k", b"abc"]),
            Reply::Error(b"ERR value is not an integer or out of range".to_vec())
        );
    }
}
