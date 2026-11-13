use std::time::Instant;

use super::{CommandSpec, wrong_args_reply};
use crate::{reply::Reply, store::Store};

pub(crate) struct Persist {
    key: Vec<u8>,
}

impl CommandSpec for Persist {
    const NAME: &'static [u8] = b"PERSIST";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, Reply> {
        let mut args = args.into_iter();
        match (args.next(), args.next()) {
            (Some(key), None) => Ok(Self { key }),
            _ => Err(wrong_args_reply(Self::NAME)),
        }
    }

    /// Replies 1 only if a deadline was actually removed.
    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        Ok(match store.set_deadline(&self.key, None, now) {
            Some(Some(_)) => Reply::Integer(1),
            Some(None) | None => Reply::Integer(0),
        })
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
    fn persist_counts_only_a_removed_deadline() {
        let mut store = Store::default();
        assert_eq!(reply_in(&mut store, &[b"PERSIST", b"k"]), Reply::Integer(0));
        reply_in(&mut store, &[b"SET", b"k", b"v"]);
        assert_eq!(reply_in(&mut store, &[b"PERSIST", b"k"]), Reply::Integer(0));
        reply_in(&mut store, &[b"EXPIRE", b"k", b"100"]);
        assert_eq!(reply_in(&mut store, &[b"PERSIST", b"k"]), Reply::Integer(1));
        assert_eq!(reply_in(&mut store, &[b"TTL", b"k"]), Reply::Integer(-1));
    }

    #[test]
    fn persist_needs_exactly_one_key() {
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'persist' command".to_vec());
        assert_eq!(reply_for(&[b"PERSIST"]), wrong);
        assert_eq!(reply_for(&[b"PERSIST", b"a", b"b"]), wrong);
    }
}
