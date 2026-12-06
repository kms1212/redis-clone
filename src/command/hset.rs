use std::time::Instant;

use super::{CommandSpec, ParseError, arity_error, wrong_args_reply};
use crate::{
    reply::Reply,
    store::{Store, Update},
};

/// `HSET key field value [field value ...]`
pub(crate) struct HSet {
    key: Vec<u8>,
    pairs: Vec<(Vec<u8>, Vec<u8>)>,
}

impl CommandSpec for HSet {
    const NAME: &'static [u8] = b"HSET";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let mut args = args.into_iter();
        let Some(key) = args.next() else {
            return Err(arity_error(Self::NAME));
        };
        let mut pairs = Vec::new();
        while let Some(field) = args.next() {
            let Some(value) = args.next() else {
                // Same message either way, as in real Redis. But with a pair before it, the
                // count fits HSET's arity (at least a key, a field and a value), so real
                // Redis finds this only when it runs.
                return Err(if pairs.is_empty() {
                    arity_error(Self::NAME)
                } else {
                    ParseError::Invalid(wrong_args_reply(Self::NAME))
                });
            };
            pairs.push((field, value));
        }
        if pairs.is_empty() {
            return Err(arity_error(Self::NAME));
        }
        Ok(Self { key, pairs })
    }

    /// Replies with how many fields are new. Fields already there count for nothing.
    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        let added = store.update_hash(self.key, now, |hash| {
            let added = self
                .pairs
                .into_iter()
                .map(|(field, value)| hash.set(field, value))
                .filter(|&added| added)
                .count();
            // A change even if every field already had that value, as in real Redis.
            Update::Changed(added)
        })?;
        // Fits: a hash cannot hold anywhere near i64::MAX fields.
        Ok(Reply::Integer(added as i64))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::{
        command::{reply_at, reply_for, reply_in},
        reply::Reply,
        store::Store,
    };

    fn array(elements: &[&[u8]]) -> Reply {
        Reply::Array(elements.iter().map(|e| Reply::Bulk(e.to_vec())).collect())
    }

    #[test]
    fn hset_counts_new_fields_and_keeps_the_place_of_old_ones() {
        let mut store = Store::default();
        assert_eq!(
            reply_in(&mut store, &[b"HSET", b"h", b"b", b"1", b"a", b"2"]),
            Reply::Integer(2)
        );
        assert_eq!(
            reply_in(&mut store, &[b"hset", b"h", b"a", b"9", b"c", b"3", b"c", b"4"]),
            Reply::Integer(1)
        );
        assert_eq!(
            reply_in(&mut store, &[b"HGETALL", b"h"]),
            array(&[b"b", b"1", b"a", b"9", b"c", b"4"])
        );
    }

    #[test]
    fn hset_keeps_the_deadline_but_an_expired_key_starts_over() {
        let now = Instant::now();
        let mut store = Store::default();
        reply_at(&mut store, now, &[b"HSET", b"h", b"f", b"v"]);
        reply_at(&mut store, now, &[b"EXPIRE", b"h", b"100"]);
        reply_at(&mut store, now, &[b"HSET", b"h", b"g", b"w"]);
        assert_eq!(reply_at(&mut store, now, &[b"TTL", b"h"]), Reply::Integer(100));

        let later = now + Duration::from_secs(100);
        assert_eq!(
            reply_at(&mut store, later, &[b"HSET", b"h", b"f", b"v"]),
            Reply::Integer(1)
        );
        assert_eq!(reply_at(&mut store, later, &[b"TTL", b"h"]), Reply::Integer(-1));
    }

    #[test]
    fn hash_and_other_types_refuse_each_others_commands() {
        let mut store = Store::default();
        let wrong_type = Reply::Error(
            b"WRONGTYPE Operation against a key holding the wrong kind of value".to_vec(),
        );
        reply_in(&mut store, &[b"SET", b"s", b"v"]);
        assert_eq!(reply_in(&mut store, &[b"HSET", b"s", b"f", b"v"]), wrong_type);
        assert_eq!(reply_in(&mut store, &[b"GET", b"s"]), Reply::Bulk(b"v".to_vec()));

        reply_in(&mut store, &[b"HSET", b"h", b"f", b"v"]);
        let frames: [&[&[u8]]; 4] = [
            &[b"GET", b"h"],
            &[b"INCR", b"h"],
            &[b"LPUSH", b"h", b"x"],
            &[b"LRANGE", b"h", b"0", b"-1"],
        ];
        for frame in frames {
            assert_eq!(reply_in(&mut store, frame), wrong_type);
        }
        assert_eq!(reply_in(&mut store, &[b"HGETALL", b"h"]), array(&[b"f", b"v"]));
    }

    #[test]
    fn hset_needs_a_key_and_whole_field_value_pairs() {
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'hset' command".to_vec());
        assert_eq!(reply_for(&[b"HSET"]), wrong);
        assert_eq!(reply_for(&[b"HSET", b"h"]), wrong);
        assert_eq!(reply_for(&[b"HSET", b"h", b"f"]), wrong);
        assert_eq!(reply_for(&[b"HSET", b"h", b"f", b"v", b"g"]), wrong);
    }
}
