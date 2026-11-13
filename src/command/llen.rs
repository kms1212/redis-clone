use std::time::Instant;

use super::{CommandSpec, wrong_args_reply};
use crate::{reply::Reply, store::Store};

/// `LLEN key`
pub(crate) struct LLen {
    key: Vec<u8>,
}

impl CommandSpec for LLen {
    const NAME: &'static [u8] = b"LLEN";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, Reply> {
        let mut args = args.into_iter();
        match (args.next(), args.next()) {
            (Some(key), None) => Ok(Self { key }),
            _ => Err(wrong_args_reply(Self::NAME)),
        }
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        // A missing key is an empty list. Reading goes through `get`, not `update_list`:
        // nothing changes, so there is no key to create or remove.
        let Some(value) = store.get(&self.key, now) else {
            return Ok(Reply::Integer(0));
        };
        // Fits: a list cannot hold anywhere near i64::MAX elements.
        Ok(Reply::Integer(value.as_list()?.len() as i64))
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
    fn llen_counts_elements_and_a_missing_key_is_empty() {
        let mut store = Store::default();
        assert_eq!(reply_in(&mut store, &[b"LLEN", b"l"]), Reply::Integer(0));
        // Asking did not create the key.
        assert_eq!(reply_in(&mut store, &[b"EXISTS", b"l"]), Reply::Integer(0));
        reply_in(&mut store, &[b"RPUSH", b"l", b"a", b"b"]);
        assert_eq!(reply_in(&mut store, &[b"llen", b"l"]), Reply::Integer(2));
    }

    #[test]
    fn llen_of_a_string_key_is_a_wrong_type_error() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"SET", b"s", b"v"]);
        assert_eq!(
            reply_in(&mut store, &[b"LLEN", b"s"]),
            Reply::Error(
                b"WRONGTYPE Operation against a key holding the wrong kind of value".to_vec()
            )
        );
    }

    #[test]
    fn llen_needs_exactly_one_key() {
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'llen' command".to_vec());
        assert_eq!(reply_for(&[b"LLEN"]), wrong);
        assert_eq!(reply_for(&[b"LLEN", b"a", b"b"]), wrong);
    }
}
