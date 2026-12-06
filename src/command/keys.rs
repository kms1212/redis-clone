use std::time::Instant;

use super::{CommandSpec, ParseError, glob, one_arg};
use crate::{reply::Reply, store::Store};

/// `KEYS pattern`. Looks at every key at once, so it holds up every other client for as
/// long as that takes: what SCAN exists to avoid.
pub(crate) struct Keys {
    pattern: Vec<u8>,
}

impl CommandSpec for Keys {
    const NAME: &'static [u8] = b"KEYS";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let pattern = one_arg(args, Self::NAME)?;
        Ok(Self { pattern })
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        let keys = store
            .keys(now)
            .filter(|key| matches_all_or(&self.pattern, key))
            .map(|key| Reply::Bulk(key.to_vec()))
            .collect();
        Ok(Reply::Array(keys))
    }
}

/// `*` alone matches every key without looking, as in real Redis. The glob rules alone
/// would not match the empty key with it.
pub(super) fn matches_all_or(pattern: &[u8], key: &[u8]) -> bool {
    pattern == b"*" || glob::matches(pattern, key)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::{
        command::{reply_at, reply_for},
        reply::Reply,
        store::Store,
    };

    fn sorted(reply: Reply) -> Vec<Vec<u8>> {
        let Reply::Array(keys) = reply else {
            panic!("not an array: {reply:?}");
        };
        let mut keys: Vec<Vec<u8>> = keys
            .into_iter()
            .map(|key| match key {
                Reply::Bulk(key) => key,
                other => panic!("not a bulk string: {other:?}"),
            })
            .collect();
        keys.sort();
        keys
    }

    #[test]
    fn keys_returns_live_keys_that_match_including_the_empty_key_for_a_star() {
        let now = Instant::now();
        let mut store = Store::default();
        for key in [&b"one"[..], b"two", b"three", b""] {
            reply_at(&mut store, now, &[b"SET", key, b"v"]);
        }
        reply_at(&mut store, now, &[b"SET", b"gone", b"v", b"PX", b"10"]);
        let later = now + Duration::from_millis(10);
        assert_eq!(
            sorted(reply_at(&mut store, later, &[b"KEYS", b"t*"])),
            [b"three".to_vec(), b"two".to_vec()]
        );
        assert_eq!(
            sorted(reply_at(&mut store, later, &[b"KEYS", b"*"])),
            [b"".to_vec(), b"one".to_vec(), b"three".to_vec(), b"two".to_vec()]
        );
        // Skipped, not removed: DBSIZE still counts it, as in real Redis.
        assert_eq!(
            reply_at(&mut store, later, &[b"DBSIZE"]),
            Reply::Integer(5)
        );
    }

    #[test]
    fn keys_needs_exactly_one_pattern() {
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'keys' command".to_vec());
        assert_eq!(reply_for(&[b"KEYS"]), wrong);
        assert_eq!(reply_for(&[b"KEYS", b"a", b"b"]), wrong);
    }
}
