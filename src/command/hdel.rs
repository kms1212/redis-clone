use std::time::Instant;

use super::{CommandSpec, key_and_more, ParseError};
use crate::{
    reply::Reply,
    store::{Store, Update},
};

/// `HDEL key field [field ...]`
pub(crate) struct HDel {
    key: Vec<u8>,
    fields: Vec<Vec<u8>>,
}

impl CommandSpec for HDel {
    const NAME: &'static [u8] = b"HDEL";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let (key, fields) = key_and_more(args, Self::NAME)?;
        Ok(Self { key, fields })
    }

    /// Replies with how many fields were there. A field named twice counts once: the second
    /// time, it is already gone. Removing the last field removes the key, which
    /// `update_hash` does, not this command.
    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        let removed = store.update_hash(self.key, now, |hash| {
            let removed = self
                .fields
                .iter()
                .filter(|field| hash.remove(field))
                .count();
            Update::changed_if(removed > 0, removed)
        })?;
        // Fits: a hash cannot hold anywhere near i64::MAX fields.
        Ok(Reply::Integer(removed as i64))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use crate::{
        command::{reply_at, reply_for, reply_in},
        reply::Reply,
        store::Store,
    };

    #[test]
    fn hdel_counts_fields_that_were_there() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"HSET", b"h", b"a", b"1", b"b", b"2", b"c", b"3"]);
        assert_eq!(
            reply_in(&mut store, &[b"HDEL", b"h", b"a", b"x", b"a"]),
            Reply::Integer(1)
        );
        assert_eq!(reply_in(&mut store, &[b"HDEL", b"nokey", b"f"]), Reply::Integer(0));
        assert_eq!(
            reply_in(&mut store, &[b"HGETALL", b"h"]),
            Reply::Array(vec![
                Reply::Bulk(b"b".to_vec()),
                Reply::Bulk(b"2".to_vec()),
                Reply::Bulk(b"c".to_vec()),
                Reply::Bulk(b"3".to_vec()),
            ])
        );
    }

    #[test]
    fn removing_the_last_field_removes_the_key_and_its_deadline() {
        let now = Instant::now();
        let mut store = Store::default();
        reply_at(&mut store, now, &[b"HSET", b"h", b"f", b"v"]);
        reply_at(&mut store, now, &[b"EXPIRE", b"h", b"100"]);
        assert_eq!(
            reply_at(&mut store, now, &[b"HDEL", b"h", b"f"]),
            Reply::Integer(1)
        );
        assert_eq!(reply_at(&mut store, now, &[b"EXISTS", b"h"]), Reply::Integer(0));
        reply_at(&mut store, now, &[b"HSET", b"h", b"f", b"v"]);
        assert_eq!(reply_at(&mut store, now, &[b"TTL", b"h"]), Reply::Integer(-1));
    }

    #[test]
    fn hdel_needs_a_key_and_at_least_one_field() {
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'hdel' command".to_vec());
        assert_eq!(reply_for(&[b"HDEL"]), wrong);
        assert_eq!(reply_for(&[b"HDEL", b"h"]), wrong);
    }
}
