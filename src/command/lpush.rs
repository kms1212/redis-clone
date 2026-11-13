use std::time::Instant;

use super::{CommandSpec, wrong_args_reply};
use crate::{reply::Reply, store::Store, value::End};

/// `LPUSH key element [element ...]`
pub(crate) struct LPush {
    key: Vec<u8>,
    elements: Vec<Vec<u8>>,
}

impl CommandSpec for LPush {
    const NAME: &'static [u8] = b"LPUSH";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, Reply> {
        let (key, elements) = parse_push(args, Self::NAME)?;
        Ok(Self { key, elements })
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        push(store, self.key, self.elements, End::Left, now)
    }
}

/// Splits the arguments of LPUSH / RPUSH into the key and at least one element.
pub(super) fn parse_push(
    args: Vec<Vec<u8>>,
    name: &[u8],
) -> Result<(Vec<u8>, Vec<Vec<u8>>), Reply> {
    let mut args = args.into_iter();
    let Some(key) = args.next() else {
        return Err(wrong_args_reply(name));
    };
    let elements: Vec<_> = args.collect();
    if elements.is_empty() {
        return Err(wrong_args_reply(name));
    }
    Ok((key, elements))
}

/// Adds the elements one by one at `end` and replies with the new length. A missing key
/// starts as an empty list. LPUSH and RPUSH only decide the end.
///
/// One by one is why `LPUSH k a b c` leaves the list as c, b, a.
pub(super) fn push(
    store: &mut Store,
    key: Vec<u8>,
    elements: Vec<Vec<u8>>,
    end: End,
    now: Instant,
) -> Result<Reply, Reply> {
    // The closure runs with the list while the store handles creating the key. `?` turns
    // a key of another type into the WRONGTYPE reply.
    let len = store.update_list(key, now, |list| {
        for element in elements {
            list.push(end, element);
        }
        list.len()
    })?;
    // Fits: a list cannot hold anywhere near i64::MAX elements.
    Ok(Reply::Integer(len as i64))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::{
        command::{reply_at, reply_for, reply_in},
        reply::Reply,
        store::Store,
    };

    const WRONG_TYPE: &[u8] = b"WRONGTYPE Operation against a key holding the wrong kind of value";

    #[test]
    fn push_replies_with_the_new_length() {
        let mut store = Store::default();
        assert_eq!(
            reply_in(&mut store, &[b"RPUSH", b"l", b"a", b"b", b"c"]),
            Reply::Integer(3)
        );
        assert_eq!(
            reply_in(&mut store, &[b"lpush", b"l", b"x", b"y"]),
            Reply::Integer(5)
        );
        assert_eq!(reply_in(&mut store, &[b"EXISTS", b"l"]), Reply::Integer(1));
    }

    #[test]
    fn push_to_a_string_key_is_a_wrong_type_error_and_leaves_the_string() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"SET", b"s", b"v"]);
        let wrong_type = Reply::Error(WRONG_TYPE.to_vec());
        assert_eq!(reply_in(&mut store, &[b"LPUSH", b"s", b"a"]), wrong_type);
        assert_eq!(reply_in(&mut store, &[b"RPUSH", b"s", b"a"]), wrong_type);
        assert_eq!(
            reply_in(&mut store, &[b"GET", b"s"]),
            Reply::Bulk(b"v".to_vec())
        );
    }

    #[test]
    fn string_commands_on_a_list_key_are_wrong_type_errors() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"RPUSH", b"l", b"a"]);
        let wrong_type = Reply::Error(WRONG_TYPE.to_vec());
        let frames: [&[&[u8]]; 5] = [
            &[b"GET", b"l"],
            &[b"INCR", b"l"],
            &[b"DECR", b"l"],
            &[b"INCRBY", b"l", b"1"],
            &[b"DECRBY", b"l", b"1"],
        ];
        for frame in frames {
            assert_eq!(reply_in(&mut store, frame), wrong_type);
        }
        // The list is still there, with nothing added.
        assert_eq!(
            reply_in(&mut store, &[b"RPUSH", b"l", b"b"]),
            Reply::Integer(2)
        );
    }

    #[test]
    fn set_replaces_a_list_whatever_its_type() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"RPUSH", b"l", b"a"]);
        assert_eq!(
            reply_in(&mut store, &[b"SET", b"l", b"v", b"NX"]),
            Reply::Null
        );
        assert_eq!(
            reply_in(&mut store, &[b"SET", b"l", b"v"]),
            Reply::Simple("OK")
        );
        assert_eq!(
            reply_in(&mut store, &[b"GET", b"l"]),
            Reply::Bulk(b"v".to_vec())
        );
    }

    #[test]
    fn push_keeps_the_deadline_but_an_expired_key_starts_over() {
        let now = Instant::now();
        let mut store = Store::default();
        reply_at(&mut store, now, &[b"RPUSH", b"l", b"a"]);
        reply_at(&mut store, now, &[b"EXPIRE", b"l", b"100"]);
        reply_at(&mut store, now, &[b"RPUSH", b"l", b"b"]);
        assert_eq!(
            reply_at(&mut store, now, &[b"TTL", b"l"]),
            Reply::Integer(100)
        );
        // An expired string is a missing key, so pushing to it is not a type error.
        reply_at(&mut store, now, &[b"SET", b"s", b"v", b"EX", b"100"]);

        let later = now + Duration::from_secs(100);
        assert_eq!(
            reply_at(&mut store, later, &[b"RPUSH", b"l", b"c"]),
            Reply::Integer(1)
        );
        assert_eq!(
            reply_at(&mut store, later, &[b"TTL", b"l"]),
            Reply::Integer(-1)
        );
        assert_eq!(
            reply_at(&mut store, later, &[b"LPUSH", b"s", b"a"]),
            Reply::Integer(1)
        );
    }

    #[test]
    fn push_needs_a_key_and_at_least_one_element() {
        for (name, lower) in [(&b"LPUSH"[..], "lpush"), (b"RPUSH", "rpush")] {
            let wrong = Reply::Error(
                format!("ERR wrong number of arguments for '{lower}' command").into_bytes(),
            );
            assert_eq!(reply_for(&[name]), wrong);
            assert_eq!(reply_for(&[name, b"k"]), wrong);
        }
    }
}
