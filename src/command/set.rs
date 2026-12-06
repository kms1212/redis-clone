use std::time::Instant;

use super::{CommandSpec, ParseError, arity_error, invalid_expire_reply, not_integer_reply};
use crate::{
    integer::Integer,
    reply::Reply,
    store::{Deadline, Store, TimeUnit},
    value::{Str, Value},
};

/// `SET key value [NX | XX] [EX seconds | PX milliseconds]`, options in any order and any
/// case. GET, KEEPTTL, EXAT, and PXAT are not implemented: they are syntax errors here.
pub(crate) struct Set {
    key: Vec<u8>,
    value: Vec<u8>,
    /// EX or PX, with an amount already checked to be positive.
    expiry: Option<(TimeUnit, i64)>,
    condition: Option<Condition>,
}

/// When SET is allowed to write.
#[derive(Clone, Copy, PartialEq)]
enum Condition {
    /// NX
    IfMissing,
    /// XX
    IfExists,
}

impl CommandSpec for Set {
    const NAME: &'static [u8] = b"SET";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let mut args = args.into_iter();
        let (Some(key), Some(value)) = (args.next(), args.next()) else {
            return Err(arity_error(Self::NAME));
        };

        let syntax_error = || Reply::Error(b"ERR syntax error".to_vec());
        let mut condition = None;
        // The amount stays unparsed until every option has been read: real Redis reports a
        // syntax error before a bad number (`SET k v EX abc PX 1` is a syntax error).
        let mut expiry: Option<(TimeUnit, Vec<u8>)> = None;
        while let Some(option) = args.next() {
            let is = |name: &[u8]| option.eq_ignore_ascii_case(name);
            // Repeating the same option is allowed (the last one wins); combining opposite
            // ones (NX with XX, EX with PX) is not.
            let unit = if is(b"NX") && condition != Some(Condition::IfExists) {
                condition = Some(Condition::IfMissing);
                continue;
            } else if is(b"XX") && condition != Some(Condition::IfMissing) {
                condition = Some(Condition::IfExists);
                continue;
            } else if is(b"EX") {
                TimeUnit::Seconds
            } else if is(b"PX") {
                TimeUnit::Milliseconds
            } else {
                return Err(ParseError::Invalid(syntax_error()));
            };
            if expiry.as_ref().is_some_and(|(other, _)| *other != unit) {
                return Err(ParseError::Invalid(syntax_error()));
            }
            let amount = args.next().ok_or_else(syntax_error)?;
            expiry = Some((unit, amount));
        }

        let expiry = match expiry {
            None => None,
            Some((unit, amount)) => {
                let amount = Integer::parse(&amount).map(Integer::get).ok_or_else(not_integer_reply)?;
                // Unlike EXPIRE, SET refuses a deadline that has already passed.
                if amount <= 0 {
                    return Err(ParseError::Invalid(invalid_expire_reply(Self::NAME)));
                }
                Some((unit, amount))
            }
        };
        Ok(Self {
            key,
            value,
            expiry,
            condition,
        })
    }

    /// Replies OK, or Null when NX / XX stops the write.
    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        // Checked before NX / XX, like real Redis: an out-of-range time is an error even
        // when the write would not happen anyway.
        let deadline = match self.expiry {
            None => None,
            Some((unit, amount)) => match Deadline::after(amount, unit, now) {
                Some(deadline) => Some(deadline),
                None => return Err(invalid_expire_reply(Self::NAME)),
            },
        };
        let allowed = match self.condition {
            None => true,
            Some(Condition::IfMissing) => !store.contains(&self.key, now),
            Some(Condition::IfExists) => store.contains(&self.key, now),
        };
        if !allowed {
            return Ok(Reply::Null);
        }
        // Both are moved in: the bytes read from the socket become the stored value as is.
        // Without EX / PX the deadline is None, which also drops any deadline the key had.
        store.set(self.key, Value::Str(Str::new(self.value)), deadline);
        Ok(Reply::Simple("OK"))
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
    fn set_with_ex_or_px_expires_the_key() {
        let now = Instant::now();
        let mut store = Store::default();
        reply_at(&mut store, now, &[b"SET", b"s", b"v", b"ex", b"10"]);
        reply_at(&mut store, now, &[b"SET", b"m", b"v", b"PX", b"10"]);
        // The same option twice: the last one wins.
        reply_at(&mut store, now, &[b"SET", b"t", b"v", b"EX", b"10", b"EX", b"20"]);

        let later = now + Duration::from_millis(10);
        assert_eq!(reply_at(&mut store, later, &[b"GET", b"m"]), Reply::Null);
        assert_eq!(reply_at(&mut store, later, &[b"TTL", b"s"]), Reply::Integer(10));
        assert_eq!(reply_at(&mut store, later, &[b"TTL", b"t"]), Reply::Integer(20));
    }

    #[test]
    fn set_without_options_drops_the_deadline() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"SET", b"k", b"v", b"EX", b"100"]);
        reply_in(&mut store, &[b"SET", b"k", b"v2"]);
        assert_eq!(reply_in(&mut store, &[b"TTL", b"k"]), Reply::Integer(-1));
    }

    #[test]
    fn nx_writes_only_missing_keys_and_xx_only_existing_ones() {
        let mut store = Store::default();
        let ok = Reply::Simple("OK");
        assert_eq!(reply_in(&mut store, &[b"SET", b"k", b"v1", b"XX"]), Reply::Null);
        assert_eq!(reply_in(&mut store, &[b"SET", b"k", b"v1", b"NX"]), ok);
        assert_eq!(reply_in(&mut store, &[b"SET", b"k", b"v2", b"nx"]), Reply::Null);
        assert_eq!(reply_in(&mut store, &[b"SET", b"k", b"v3", b"XX"]), ok);
        assert_eq!(reply_in(&mut store, &[b"GET", b"k"]), Reply::Bulk(b"v3".to_vec()));
    }

    #[test]
    fn nx_treats_an_expired_key_as_missing() {
        let now = Instant::now();
        let mut store = Store::default();
        reply_at(&mut store, now, &[b"SET", b"k", b"v1", b"PX", b"10"]);
        let later = now + Duration::from_millis(10);
        assert_eq!(
            reply_at(&mut store, later, &[b"SET", b"k", b"v2", b"NX"]),
            Reply::Simple("OK")
        );
    }

    #[test]
    fn set_argument_errors() {
        let mut store = Store::default();
        let wrong = Reply::Error(b"ERR wrong number of arguments for 'set' command".to_vec());
        let syntax = Reply::Error(b"ERR syntax error".to_vec());
        let not_integer = Reply::Error(b"ERR value is not an integer or out of range".to_vec());
        let invalid = Reply::Error(b"ERR invalid expire time in 'set' command".to_vec());
        let cases: [(&[&[u8]], &Reply); 13] = [
            (&[b"SET"], &wrong),
            (&[b"SET", b"k"], &wrong),
            (&[b"SET", b"k", b"v", b"foo"], &syntax),
            (&[b"SET", b"k", b"v", b"EX"], &syntax),
            (&[b"SET", b"k", b"v", b"EX", b"10", b"PX", b"10"], &syntax),
            (&[b"SET", b"k", b"v", b"NX", b"XX"], &syntax),
            (&[b"SET", b"k", b"v", b"EX", b"abc", b"PX", b"1"], &syntax),
            (&[b"SET", b"k", b"v", b"EX", b"abc"], &not_integer),
            (&[b"SET", b"k", b"v", b"EX", b"05"], &not_integer),
            (&[b"SET", b"k", b"v", b"EX", b"0"], &invalid),
            (&[b"SET", b"k", b"v", b"EX", b"-5"], &invalid),
            (&[b"SET", b"k", b"v", b"PX", b"0"], &invalid),
            (&[b"SET", b"k", b"v", b"EX", b"9223372036854775807"], &invalid),
        ];
        for (frame, expected) in cases {
            assert_eq!(&reply_in(&mut store, frame), expected);
        }
        assert_eq!(reply_in(&mut store, &[b"GET", b"k"]), Reply::Null);
    }
}
