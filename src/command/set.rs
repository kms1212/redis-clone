use std::time::Instant;

use super::{CommandSpec, wrong_args_reply};
use crate::{store::Store, reply::Reply};

/// `SET key value`. Options (EX, PX, NX, XX, ...) arrive in S04; until then any extra
/// argument is a syntax error, which matches real Redis only for unknown options.
pub(crate) struct Set {
    key: Vec<u8>,
    value: Vec<u8>,
}

impl CommandSpec for Set {
    const NAME: &'static [u8] = b"SET";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, Reply> {
        let mut args = args.into_iter();
        match (args.next(), args.next(), args.next()) {
            (Some(key), Some(value), None) => Ok(Self { key, value }),
            (Some(_), Some(_), Some(_)) => Err(Reply::Error(b"ERR syntax error".to_vec())),
            _ => Err(wrong_args_reply(Self::NAME)),
        }
    }

    fn execute(self, store: &mut Store, _now: Instant) -> Reply {
        // Both are moved in: the bytes read from the socket become the stored value as is.
        store.set(self.key, self.value, None);
        Reply::Simple("OK")
    }
}

#[cfg(test)]
mod tests {
    use crate::{command::reply_in, store::Store, reply::Reply};

    #[test]
    fn set_overwrites_and_replies_ok() {
        let mut store = Store::default();
        assert_eq!(
            reply_in(&mut store, &[b"SET", b"k", b"v1"]),
            Reply::Simple("OK")
        );
        assert_eq!(
            reply_in(&mut store, &[b"SET", b"k", b"v2"]),
            Reply::Simple("OK")
        );
        assert_eq!(reply_in(&mut store, &[b"GET", b"k"]), Reply::Bulk(b"v2".to_vec()));
    }

    #[test]
    fn set_argument_errors() {
        let mut store = Store::default();
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'set' command".to_vec());
        assert_eq!(reply_in(&mut store, &[b"SET"]), wrong);
        assert_eq!(reply_in(&mut store, &[b"SET", b"k"]), wrong);
        assert_eq!(
            reply_in(&mut store, &[b"SET", b"k", b"v", b"foo"]),
            Reply::Error(b"ERR syntax error".to_vec())
        );
        assert_eq!(reply_in(&mut store, &[b"GET", b"k"]), Reply::Null);
    }
}
