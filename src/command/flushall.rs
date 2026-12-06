use std::time::Instant;

use super::{CommandSpec, ParseError};
use crate::{reply::Reply, store::Store};

/// `FLUSHALL`. The ASYNC / SYNC options are not implemented: any argument is a syntax error.
pub(crate) struct FlushAll;

impl CommandSpec for FlushAll {
    const NAME: &'static [u8] = b"FLUSHALL";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        if !args.is_empty() {
            return Err(ParseError::Invalid(Reply::Error(b"ERR syntax error".to_vec())));
        }
        Ok(Self)
    }

    fn execute(self, store: &mut Store, _now: Instant) -> Result<Reply, Reply> {
        store.clear();
        Ok(Reply::Simple("OK"))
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
    fn flushall_removes_every_key() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"SET", b"a", b"1"]);
        reply_in(&mut store, &[b"SET", b"b", b"2", b"EX", b"100"]);
        assert_eq!(reply_in(&mut store, &[b"FLUSHALL"]), Reply::Simple("OK"));
        assert_eq!(reply_in(&mut store, &[b"DBSIZE"]), Reply::Integer(0));
    }

    #[test]
    fn flushall_rejects_arguments() {
        assert_eq!(
            reply_for(&[b"FLUSHALL", b"foo"]),
            Reply::Error(b"ERR syntax error".to_vec())
        );
    }
}
