use std::time::Instant;

use super::{CommandSpec, incrby::increment, wrong_args_reply};
use crate::{integer::Integer, reply::Reply, store::Store};

/// `INCR key`: INCRBY with an increment of 1.
pub(crate) struct Incr {
    key: Vec<u8>,
}

impl CommandSpec for Incr {
    const NAME: &'static [u8] = b"INCR";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, Reply> {
        let mut args = args.into_iter();
        match (args.next(), args.next()) {
            (Some(key), None) => Ok(Self { key }),
            _ => Err(wrong_args_reply(Self::NAME)),
        }
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        increment(store, self.key, Integer::from(1), now)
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
    fn incr_adds_one() {
        let mut store = Store::default();
        assert_eq!(reply_in(&mut store, &[b"INCR", b"n"]), Reply::Integer(1));
        assert_eq!(reply_in(&mut store, &[b"iNcR", b"n"]), Reply::Integer(2));
        reply_in(&mut store, &[b"SET", b"max", b"9223372036854775807"]);
        assert_eq!(
            reply_in(&mut store, &[b"INCR", b"max"]),
            Reply::Error(b"ERR increment or decrement would overflow".to_vec())
        );
    }

    #[test]
    fn incr_needs_exactly_one_key() {
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'incr' command".to_vec());
        assert_eq!(reply_for(&[b"INCR"]), wrong);
        assert_eq!(reply_for(&[b"INCR", b"a", b"b"]), wrong);
    }
}
