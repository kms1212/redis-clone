use std::time::Instant;

use super::{CommandSpec, not_integer_reply, wrong_args_reply};
use crate::{integer::Integer, reply::Reply, store::Store};

/// `LRANGE key start stop`
pub(crate) struct LRange {
    key: Vec<u8>,
    start: i64,
    stop: i64,
}

impl CommandSpec for LRange {
    const NAME: &'static [u8] = b"LRANGE";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, Reply> {
        let mut args = args.into_iter();
        let (Some(key), Some(start), Some(stop), None) =
            (args.next(), args.next(), args.next(), args.next())
        else {
            return Err(wrong_args_reply(Self::NAME));
        };
        // Parsed here, before the key is looked at: a bad index is reported even when
        // the key holds another type, as in real Redis.
        let index = |bytes: Vec<u8>| {
            Integer::parse(&bytes)
                .map(Integer::get)
                .ok_or_else(not_integer_reply)
        };
        Ok(Self {
            key,
            start: index(start)?,
            stop: index(stop)?,
        })
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        // A missing key is an empty list.
        let Some(value) = store.get(&self.key, now) else {
            return Ok(Reply::Array(Vec::new()));
        };
        let elements = value
            .as_list()?
            .range(self.start, self.stop)
            // The list keeps its elements, so the reply gets copies (same reason as GET).
            .map(|element| Reply::Bulk(element.to_vec()))
            .collect();
        Ok(Reply::Array(elements))
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        command::{reply_for, reply_in},
        reply::Reply,
        store::Store,
    };

    fn array(elements: &[&[u8]]) -> Reply {
        Reply::Array(elements.iter().map(|e| Reply::Bulk(e.to_vec())).collect())
    }

    #[test]
    fn lrange_shows_push_order() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"RPUSH", b"l", b"a", b"b", b"c"]);
        // LPUSH adds one by one, so the last argument ends up first.
        reply_in(&mut store, &[b"LPUSH", b"l", b"x", b"y"]);
        assert_eq!(
            reply_in(&mut store, &[b"LRANGE", b"l", b"0", b"-1"]),
            array(&[b"y", b"x", b"a", b"b", b"c"])
        );
        assert_eq!(
            reply_in(&mut store, &[b"lrange", b"l", b"1", b"-2"]),
            array(&[b"x", b"a", b"b"])
        );
        assert_eq!(reply_in(&mut store, &[b"LRANGE", b"l", b"3", b"1"]), array(&[]));
    }

    #[test]
    fn lrange_of_a_missing_key_is_an_empty_array() {
        let mut store = Store::default();
        assert_eq!(reply_in(&mut store, &[b"LRANGE", b"l", b"0", b"-1"]), array(&[]));
        assert_eq!(reply_in(&mut store, &[b"EXISTS", b"l"]), Reply::Integer(0));
    }

    #[test]
    fn lrange_checks_its_indexes_before_the_type_of_the_key() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"SET", b"s", b"v"]);
        assert_eq!(
            reply_in(&mut store, &[b"LRANGE", b"s", b"0", b"-1"]),
            Reply::Error(
                b"WRONGTYPE Operation against a key holding the wrong kind of value".to_vec()
            )
        );
        let not_integer = Reply::Error(b"ERR value is not an integer or out of range".to_vec());
        assert_eq!(reply_in(&mut store, &[b"LRANGE", b"s", b"a", b"1"]), not_integer);
        assert_eq!(reply_in(&mut store, &[b"LRANGE", b"s", b"0", b"05"]), not_integer);
    }

    #[test]
    fn lrange_needs_a_key_and_two_indexes() {
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'lrange' command".to_vec());
        assert_eq!(reply_for(&[b"LRANGE"]), wrong);
        assert_eq!(reply_for(&[b"LRANGE", b"k", b"0"]), wrong);
        assert_eq!(reply_for(&[b"LRANGE", b"k", b"0", b"1", b"2"]), wrong);
        // The count comes first: with too few arguments a bad index is not looked at.
        assert_eq!(reply_for(&[b"LRANGE", b"k", b"a"]), wrong);
    }
}
