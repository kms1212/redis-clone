use std::time::Instant;

use super::{CommandSpec, wrong_args_reply};
use crate::{reply::Reply, store::Store, value::End};

/// `LPOP key`. The optional count argument of real Redis is not implemented.
pub(crate) struct LPop {
    key: Vec<u8>,
}

impl CommandSpec for LPop {
    const NAME: &'static [u8] = b"LPOP";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, Reply> {
        let key = parse_pop(args, Self::NAME)?;
        Ok(Self { key })
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        pop(store, self.key, End::Left, now)
    }
}

/// The single key LPOP / RPOP take.
pub(super) fn parse_pop(args: Vec<Vec<u8>>, name: &[u8]) -> Result<Vec<u8>, Reply> {
    let mut args = args.into_iter();
    match (args.next(), args.next()) {
        (Some(key), None) => Ok(key),
        _ => Err(wrong_args_reply(name)),
    }
}

/// Takes one element off `end` and replies with it, or with Null when the key is missing.
/// LPOP and RPOP only decide the end.
///
/// Popping the last element removes the key: `update_list` does that, not this function.
pub(super) fn pop(
    store: &mut Store,
    key: Vec<u8>,
    end: End,
    now: Instant,
) -> Result<Reply, Reply> {
    let element = store.update_list(key, now, |list| list.pop(end))?;
    Ok(match element {
        // The element moves out of the list into the reply: no copy.
        Some(element) => Reply::Bulk(element),
        None => Reply::Null,
    })
}

#[cfg(test)]
mod tests {
    use crate::{
        command::{reply_for, reply_in},
        reply::Reply,
        store::Store,
    };

    #[test]
    fn lpop_takes_from_the_left_and_rpop_from_the_right() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"RPUSH", b"l", b"a", b"b", b"c"]);
        assert_eq!(
            reply_in(&mut store, &[b"LPOP", b"l"]),
            Reply::Bulk(b"a".to_vec())
        );
        assert_eq!(
            reply_in(&mut store, &[b"rpop", b"l"]),
            Reply::Bulk(b"c".to_vec())
        );
        assert_eq!(reply_in(&mut store, &[b"LLEN", b"l"]), Reply::Integer(1));
    }

    #[test]
    fn pop_from_a_missing_key_is_null_and_creates_nothing() {
        let mut store = Store::default();
        assert_eq!(reply_in(&mut store, &[b"LPOP", b"l"]), Reply::Null);
        assert_eq!(reply_in(&mut store, &[b"RPOP", b"l"]), Reply::Null);
        assert_eq!(reply_in(&mut store, &[b"DBSIZE"]), Reply::Integer(0));
    }

    #[test]
    fn popping_the_last_element_removes_the_key_and_its_deadline() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"RPUSH", b"l", b"a"]);
        reply_in(&mut store, &[b"EXPIRE", b"l", b"100"]);
        assert_eq!(
            reply_in(&mut store, &[b"RPOP", b"l"]),
            Reply::Bulk(b"a".to_vec())
        );
        assert_eq!(reply_in(&mut store, &[b"EXISTS", b"l"]), Reply::Integer(0));
        assert_eq!(reply_in(&mut store, &[b"TTL", b"l"]), Reply::Integer(-2));
        // A list made again under the same name is a new key, without the old deadline.
        reply_in(&mut store, &[b"RPUSH", b"l", b"b"]);
        assert_eq!(reply_in(&mut store, &[b"TTL", b"l"]), Reply::Integer(-1));
    }

    #[test]
    fn pop_from_a_string_key_is_a_wrong_type_error() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"SET", b"s", b"v"]);
        let wrong_type = Reply::Error(
            b"WRONGTYPE Operation against a key holding the wrong kind of value".to_vec(),
        );
        assert_eq!(reply_in(&mut store, &[b"LPOP", b"s"]), wrong_type);
        assert_eq!(reply_in(&mut store, &[b"RPOP", b"s"]), wrong_type);
    }

    #[test]
    fn pop_takes_exactly_one_key() {
        for (name, lower) in [(&b"LPOP"[..], "lpop"), (b"RPOP", "rpop")] {
            let wrong = Reply::Error(
                format!("ERR wrong number of arguments for '{lower}' command").into_bytes(),
            );
            assert_eq!(reply_for(&[name]), wrong);
            // Real Redis reads a second argument as a count; here it is one too many.
            assert_eq!(reply_for(&[name, b"k", b"2"]), wrong);
        }
    }
}
