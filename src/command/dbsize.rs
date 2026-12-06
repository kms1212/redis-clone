use std::time::Instant;

use super::{CommandSpec, arity_error, ParseError};
use crate::{reply::Reply, store::Store};

pub(crate) struct DbSize;

impl CommandSpec for DbSize {
    const NAME: &'static [u8] = b"DBSIZE";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        if !args.is_empty() {
            return Err(arity_error(Self::NAME));
        }
        Ok(Self)
    }

    /// Counts expired keys that neither a read nor the expiry cycle has removed yet.
    fn execute(self, store: &mut Store, _now: Instant) -> Result<Reply, Reply> {
        // Fits: a HashMap cannot hold anywhere near i64::MAX entries.
        Ok(Reply::Integer(store.len() as i64))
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
    fn dbsize_counts_expired_keys_until_they_are_removed() {
        let now = Instant::now();
        let mut store = Store::default();
        reply_at(&mut store, now, &[b"SET", b"a", b"1", b"PX", b"10"]);
        reply_at(&mut store, now, &[b"SET", b"b", b"2"]);

        let later = now + Duration::from_millis(10);
        assert_eq!(reply_at(&mut store, later, &[b"DBSIZE"]), Reply::Integer(2));
        reply_at(&mut store, later, &[b"GET", b"a"]);
        assert_eq!(reply_at(&mut store, later, &[b"DBSIZE"]), Reply::Integer(1));
    }

    #[test]
    fn dbsize_takes_no_arguments() {
        assert_eq!(
            reply_for(&[b"DBSIZE", b"x"]),
            Reply::Error(b"ERR wrong number of arguments for 'dbsize' command".to_vec())
        );
    }
}
