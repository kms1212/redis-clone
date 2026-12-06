use std::time::Instant;

use super::{CommandSpec, one_arg, ParseError};
use crate::{reply::Reply, store::Store};

/// `HGETALL key`
pub(crate) struct HGetAll {
    key: Vec<u8>,
}

impl CommandSpec for HGetAll {
    const NAME: &'static [u8] = b"HGETALL";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let key = one_arg(args, Self::NAME)?;
        Ok(Self { key })
    }

    /// Replies with one flat array: field, value, field, value, ...
    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        // A missing key is an empty hash.
        let Some(value) = store.get(&self.key, now) else {
            return Ok(Reply::Array(Vec::new()));
        };
        let replies = value
            .as_hash()?
            .to_pairs()
            .into_iter()
            .flat_map(|(field, value)| [Reply::Bulk(field), Reply::Bulk(value)])
            .collect();
        Ok(Reply::Array(replies))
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
    fn hgetall_of_a_missing_key_is_an_empty_array_and_creates_nothing() {
        let mut store = Store::default();
        assert_eq!(
            reply_in(&mut store, &[b"HGETALL", b"h"]),
            Reply::Array(Vec::new())
        );
        assert_eq!(reply_in(&mut store, &[b"EXISTS", b"h"]), Reply::Integer(0));
    }

    #[test]
    fn hgetall_of_a_string_key_is_a_wrong_type_error() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"SET", b"s", b"v"]);
        assert_eq!(
            reply_in(&mut store, &[b"HGETALL", b"s"]),
            Reply::Error(
                b"WRONGTYPE Operation against a key holding the wrong kind of value".to_vec()
            )
        );
    }

    #[test]
    fn hgetall_needs_exactly_one_key() {
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'hgetall' command".to_vec());
        assert_eq!(reply_for(&[b"HGETALL"]), wrong);
        assert_eq!(reply_for(&[b"HGETALL", b"a", b"b"]), wrong);
    }
}
