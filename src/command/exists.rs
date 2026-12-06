use std::time::Instant;

use super::{CommandSpec, arity_error, ParseError};
use crate::{store::Store, reply::Reply};

pub(crate) struct Exists {
    keys: Vec<Vec<u8>>,
}

impl CommandSpec for Exists {
    const NAME: &'static [u8] = b"EXISTS";

    fn parse(keys: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        if keys.is_empty() {
            return Err(arity_error(Self::NAME));
        }
        Ok(Self { keys })
    }

    /// Replies with how many of the listed keys exist. Unlike DEL, a key listed twice counts
    /// twice.
    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        let found = self.keys.iter().filter(|key| store.contains(key, now)).count();
        // Fits: an array holds at most i32::MAX elements (see resp::read_array_len).
        Ok(Reply::Integer(found as i64))
    }
}

#[cfg(test)]
mod tests {
    use crate::{command::reply_in, store::Store, reply::Reply};

    #[test]
    fn exists_counts_duplicates_separately() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"SET", b"c", b"3"]);
        assert_eq!(reply_in(&mut store, &[b"EXISTS", b"c"]), Reply::Integer(1));
        assert_eq!(
            reply_in(&mut store, &[b"EXISTS", b"c", b"c", b"nokey"]),
            Reply::Integer(2)
        );
        assert_eq!(
            reply_in(&mut store, &[b"EXISTS", b"nokey"]),
            Reply::Integer(0)
        );
    }

    #[test]
    fn exists_needs_a_key() {
        assert_eq!(
            reply_in(&mut Store::default(), &[b"EXISTS"]),
            Reply::Error(b"ERR wrong number of arguments for 'exists' command".to_vec())
        );
    }
}
