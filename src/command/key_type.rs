//! `TYPE`. The module has another name because `type` is a Rust keyword.

use std::time::Instant;

use super::{CommandSpec, ParseError, one_arg};
use crate::{reply::Reply, store::Store};

/// `TYPE key`
pub(crate) struct Type {
    key: Vec<u8>,
}

impl CommandSpec for Type {
    const NAME: &'static [u8] = b"TYPE";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let key = one_arg(args, Self::NAME)?;
        Ok(Self { key })
    }

    /// A status reply (`+string`), not a bulk string. A missing or expired key is `none`.
    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        Ok(Reply::Simple(
            store.get(&self.key, now).map_or("none", |value| value.type_name()),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::{
        command::{reply_at, reply_for},
        reply::Reply,
        store::Store,
    };

    #[test]
    fn type_names_each_kind_of_value_and_none_for_a_missing_or_expired_key() {
        let now = Instant::now();
        let mut store = Store::default();
        reply_at(&mut store, now, &[b"SET", b"s", b"v"]);
        reply_at(&mut store, now, &[b"LPUSH", b"l", b"v"]);
        reply_at(&mut store, now, &[b"HSET", b"h", b"f", b"v"]);
        reply_at(&mut store, now, &[b"SET", b"gone", b"v", b"PX", b"10"]);
        let later = now + Duration::from_millis(10);
        for (key, name) in [
            (&b"s"[..], "string"),
            (b"l", "list"),
            (b"h", "hash"),
            (b"missing", "none"),
            (b"gone", "none"),
        ] {
            assert_eq!(
                reply_at(&mut store, later, &[b"TYPE", key]),
                Reply::Simple(name)
            );
        }
    }

    #[test]
    fn type_needs_exactly_one_key() {
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'type' command".to_vec());
        assert_eq!(reply_for(&[b"TYPE"]), wrong);
        assert_eq!(reply_for(&[b"TYPE", b"a", b"b"]), wrong);
    }
}
