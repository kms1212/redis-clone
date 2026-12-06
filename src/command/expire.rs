use std::time::Instant;

use super::{CommandSpec, ParseError, arity_error, invalid_expire_reply, not_integer_reply};
use crate::{
    integer::Integer,
    reply::Reply,
    store::{Deadline, Store, TimeUnit},
};

/// `EXPIRE key seconds`. The NX / XX / GT / LT options are not implemented.
pub(crate) struct Expire {
    key: Vec<u8>,
    seconds: i64,
}

impl CommandSpec for Expire {
    const NAME: &'static [u8] = b"EXPIRE";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let mut args = args.into_iter();
        let (Some(key), Some(seconds)) = (args.next(), args.next()) else {
            return Err(arity_error(Self::NAME));
        };
        // Real Redis checks options before the number, so `EXPIRE k abc foo` complains about
        // `foo`. With no option implemented, every option is unsupported.
        if let Some(option) = args.next() {
            let mut message = b"ERR Unsupported option ".to_vec();
            message.extend(option);
            return Err(ParseError::Invalid(Reply::Error(message)));
        }
        let seconds = Integer::parse(&seconds).map(Integer::get).ok_or_else(not_integer_reply)?;
        Ok(Self { key, seconds })
    }

    /// Replies 1 if the key exists, 0 if not. Zero or negative seconds delete the key.
    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        // Checked before looking the key up: a missing key still gets the range error.
        let Some(deadline) = Deadline::after(self.seconds, TimeUnit::Seconds, now) else {
            return Err(invalid_expire_reply(Self::NAME));
        };
        Ok(match store.set_deadline(&self.key, Some(deadline), now) {
            Some(_) => Reply::Integer(1),
            None => Reply::Integer(0),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::{
        command::{reply_at, reply_in},
        reply::Reply,
        store::Store,
    };

    #[test]
    fn expire_sets_a_deadline_on_existing_keys_only() {
        let now = Instant::now();
        let mut store = Store::default();
        reply_at(&mut store, now, &[b"SET", b"k", b"v"]);
        assert_eq!(
            reply_at(&mut store, now, &[b"EXPIRE", b"k", b"10"]),
            Reply::Integer(1)
        );
        assert_eq!(
            reply_at(&mut store, now, &[b"EXPIRE", b"nokey", b"10"]),
            Reply::Integer(0)
        );

        let later = now + Duration::from_secs(10);
        assert_eq!(reply_at(&mut store, later, &[b"GET", b"k"]), Reply::Null);
    }

    #[test]
    fn expire_with_zero_or_negative_seconds_deletes_the_key() {
        let mut store = Store::default();
        for seconds in [&b"0"[..], b"-1"] {
            reply_in(&mut store, &[b"SET", b"k", b"v"]);
            assert_eq!(
                reply_in(&mut store, &[b"EXPIRE", b"k", seconds]),
                Reply::Integer(1)
            );
            assert_eq!(reply_in(&mut store, &[b"EXISTS", b"k"]), Reply::Integer(0));
        }
    }

    #[test]
    fn expire_errors_match_real_redis() {
        let mut store = Store::default();
        let cases: [(&[&[u8]], &[u8]); 5] = [
            (
                &[b"EXPIRE", b"k"],
                b"ERR wrong number of arguments for 'expire' command",
            ),
            (
                &[b"EXPIRE", b"k", b"abc"],
                b"ERR value is not an integer or out of range",
            ),
            (&[b"EXPIRE", b"k", b"10", b"foo"], b"ERR Unsupported option foo"),
            (&[b"EXPIRE", b"k", b"abc", b"foo"], b"ERR Unsupported option foo"),
            (
                &[b"EXPIRE", b"nokey", b"99999999999999999"],
                b"ERR invalid expire time in 'expire' command",
            ),
        ];
        for (frame, message) in cases {
            assert_eq!(reply_in(&mut store, frame), Reply::Error(message.to_vec()));
        }
    }
}
