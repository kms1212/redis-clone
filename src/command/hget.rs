use std::time::Instant;

use super::{CommandSpec, ParseError, arity_error};
use crate::{reply::Reply, store::Store};

/// `HGET key field`
pub(crate) struct HGet {
    key: Vec<u8>,
    field: Vec<u8>,
}

impl CommandSpec for HGet {
    const NAME: &'static [u8] = b"HGET";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let mut args = args.into_iter();
        let (Some(key), Some(field), None) = (args.next(), args.next(), args.next()) else {
            return Err(arity_error(Self::NAME));
        };
        Ok(Self { key, field })
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        // A missing key is an empty hash: it has no field either.
        let Some(value) = store.get(&self.key, now) else {
            return Ok(Reply::Null);
        };
        Ok(value
            .as_hash()?
            .get(&self.field)
            .map_or(Reply::Null, Reply::Bulk))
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
    fn hget_returns_the_value_or_null() {
        let mut store = Store::default();
        assert_eq!(reply_in(&mut store, &[b"HGET", b"h", b"f"]), Reply::Null);
        reply_in(&mut store, &[b"HSET", b"h", b"f", b"v", b"e", b""]);
        assert_eq!(
            reply_in(&mut store, &[b"hget", b"h", b"f"]),
            Reply::Bulk(b"v".to_vec())
        );
        assert_eq!(reply_in(&mut store, &[b"HGET", b"h", b"g"]), Reply::Null);
        // An empty value is a bulk string, not a null: difftest cannot tell them apart.
        assert_eq!(
            reply_in(&mut store, &[b"HGET", b"h", b"e"]),
            Reply::Bulk(Vec::new())
        );
    }

    #[test]
    fn hget_needs_a_key_and_a_field() {
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'hget' command".to_vec());
        assert_eq!(reply_for(&[b"HGET", b"h"]), wrong);
        assert_eq!(reply_for(&[b"HGET", b"h", b"f", b"g"]), wrong);
    }
}
