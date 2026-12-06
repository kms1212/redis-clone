use std::time::Instant;

use super::{CommandSpec, ParseError, arity_error, keys::matches_all_or, not_integer_reply};
use crate::{integer::Integer, reply::Reply, store::Store};

/// How many keys one SCAN looks at without COUNT, as in real Redis.
const DEFAULT_COUNT: usize = 10;

/// `SCAN cursor [MATCH pattern] [COUNT count]`. The TYPE option of real Redis is not
/// implemented.
pub(crate) struct Scan {
    cursor: u64,
    pattern: Option<Vec<u8>>,
    count: usize,
}

impl CommandSpec for Scan {
    const NAME: &'static [u8] = b"SCAN";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let mut args = args.into_iter();
        let Some(cursor) = args.next() else {
            return Err(arity_error(Self::NAME));
        };
        // Checked before the options, as in real Redis.
        let cursor = parse_cursor(&cursor)
            .ok_or_else(|| Reply::Error(b"ERR invalid cursor".to_vec()))?;
        let syntax_error = || Reply::Error(b"ERR syntax error".to_vec());
        let mut scan = Self {
            cursor,
            pattern: None,
            count: DEFAULT_COUNT,
        };
        // Left to right; an option given twice keeps its last value.
        while let Some(option) = args.next() {
            let value = args.next().ok_or_else(syntax_error)?;
            if option.eq_ignore_ascii_case(b"COUNT") {
                let count = Integer::parse(&value).ok_or_else(not_integer_reply)?.get();
                // Fails for 0 and below, and only those: an i64 above 0 fits a 64-bit usize.
                scan.count = usize::try_from(count)
                    .ok()
                    .filter(|&count| count > 0)
                    .ok_or_else(syntax_error)?;
            } else if option.eq_ignore_ascii_case(b"MATCH") {
                scan.pattern = Some(value);
            } else {
                return Err(syntax_error().into());
            }
        }
        Ok(scan)
    }

    /// Replies with `[next cursor, [keys...]]`. COUNT is how many keys to look at, not how
    /// many to return: MATCH filters after looking, so a call may return none and still
    /// have more to go. The scan is over when the next cursor is 0.
    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        let (next, keys) = store.scan(self.cursor, self.count, now);
        let keys = keys
            .into_iter()
            .filter(|key| {
                self.pattern
                    .as_ref()
                    .is_none_or(|pattern| matches_all_or(pattern, key))
            })
            .map(Reply::Bulk)
            .collect();
        Ok(Reply::Array(vec![
            Reply::Bulk(next.to_string().into_bytes()),
            Reply::Array(keys),
        ]))
    }
}

/// An unsigned 64-bit decimal, optionally with a leading `+`, as real Redis accepts.
fn parse_cursor(bytes: &[u8]) -> Option<u64> {
    let digits = bytes.strip_prefix(b"+").unwrap_or(bytes);
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashSet,
        time::{Duration, Instant},
    };

    use super::*;
    use crate::command::{reply_at, reply_for, reply_in};

    /// Runs one SCAN and splits its reply into the next cursor and the keys.
    fn scan_once(store: &mut Store, args: &[&[u8]]) -> (Vec<u8>, Vec<Vec<u8>>) {
        let mut frame = vec![&b"SCAN"[..]];
        frame.extend_from_slice(args);
        let Reply::Array(mut parts) = reply_in(store, &frame) else {
            panic!("not an array");
        };
        let (Some(Reply::Array(keys)), Some(Reply::Bulk(cursor))) = (parts.pop(), parts.pop())
        else {
            panic!("not [cursor, keys]");
        };
        let keys = keys
            .into_iter()
            .map(|key| match key {
                Reply::Bulk(key) => key,
                other => panic!("not a bulk string: {other:?}"),
            })
            .collect();
        (cursor, keys)
    }

    #[test]
    fn a_full_scan_of_ten_thousand_keys_misses_none_even_while_keys_change() {
        let mut store = Store::default();
        let key = |i: usize| format!("key:{i}").into_bytes();
        for i in 0..10_000 {
            reply_in(&mut store, &[b"SET", &key(i), b"v"]);
        }
        let mut seen = HashSet::new();
        let mut cursor = b"0".to_vec();
        let mut calls = 0;
        loop {
            let (next, keys) = scan_once(&mut store, &[&cursor, b"COUNT", b"7"]);
            seen.extend(keys);
            calls += 1;
            // Between calls, other clients change the keyspace: keys 0..3000 are written
            // again (new numbers, after the cursor), 9000.. are deleted, new keys appear.
            if calls == 100 {
                for i in 0..3000 {
                    reply_in(&mut store, &[b"SET", &key(i), b"v2"]);
                }
                for i in 9000..10_000 {
                    reply_in(&mut store, &[b"DEL", &key(i)]);
                }
                for i in 10_000..10_500 {
                    reply_in(&mut store, &[b"SET", &key(i), b"v"]);
                }
            }
            if next == b"0" {
                break;
            }
            cursor = next;
        }
        // Every key that existed for the whole scan was returned.
        for i in 0..9000 {
            assert!(seen.contains(&key(i)), "missed key:{i}");
        }
    }

    #[test]
    fn match_filters_after_looking_and_expired_keys_are_removed() {
        let now = Instant::now();
        let mut store = Store::default();
        for key in [&b"user:1"[..], b"user:2", b"post:1"] {
            reply_at(&mut store, now, &[b"SET", key, b"v"]);
        }
        reply_at(&mut store, now, &[b"SET", b"user:gone", b"v", b"PX", b"10"]);
        let later = now + Duration::from_millis(10);
        let reply = reply_at(&mut store, later, &[b"SCAN", b"0", b"match", b"user:*"]);
        assert_eq!(
            reply,
            Reply::Array(vec![
                Reply::Bulk(b"0".to_vec()),
                Reply::Array(vec![
                    Reply::Bulk(b"user:1".to_vec()),
                    Reply::Bulk(b"user:2".to_vec()),
                ]),
            ])
        );
        // Unlike KEYS, SCAN removes the expired key it met, as real Redis does.
        assert_eq!(reply_at(&mut store, later, &[b"DBSIZE"]), Reply::Integer(3));

        // COUNT 1 looks at `user:1` only; MATCH may leave a call with nothing.
        let (cursor, keys) = scan_once(&mut store, &[b"0", b"COUNT", b"1", b"MATCH", b"post*"]);
        assert_ne!(cursor, b"0");
        assert!(keys.is_empty());
    }

    #[test]
    fn cursors_are_unsigned_64_bit_decimals() {
        for good in [&b"0"[..], b"+5", b"05", b"18446744073709551615"] {
            let (cursor, _) = scan_once(&mut Store::default(), &[good]);
            assert_eq!(cursor, b"0", "{}", good.escape_ascii());
        }
        let invalid = Reply::Error(b"ERR invalid cursor".to_vec());
        for bad in [&b"abc"[..], b"-1", b"18446744073709551616", b"", b"+"] {
            assert_eq!(reply_for(&[b"SCAN", bad]), invalid, "{}", bad.escape_ascii());
        }
    }

    #[test]
    fn option_errors_match_real_redis() {
        let syntax = Reply::Error(b"ERR syntax error".to_vec());
        let not_integer = Reply::Error(b"ERR value is not an integer or out of range".to_vec());
        let cases: [(&[&[u8]], &Reply); 9] = [
            (&[b"abc", b"COUNT", b"0"], &Reply::Error(b"ERR invalid cursor".to_vec())),
            (&[b"0", b"COUNT", b"x"], &not_integer),
            (&[b"0", b"COUNT", b"99999999999999999999"], &not_integer),
            (&[b"0", b"COUNT", b"0"], &syntax),
            (&[b"0", b"COUNT", b"-1"], &syntax),
            (&[b"0", b"COUNT"], &syntax),
            (&[b"0", b"MATCH"], &syntax),
            (&[b"0", b"NOPE", b"1"], &syntax),
            (&[b"0", b"MATCH", b"z", b"COUNT", b"0"], &syntax),
        ];
        for (args, expected) in cases {
            let mut frame = vec![&b"SCAN"[..]];
            frame.extend_from_slice(args);
            assert_eq!(&reply_for(&frame), expected, "{args:?}");
        }
        assert_eq!(
            reply_for(&[b"SCAN"]),
            Reply::Error(b"ERR wrong number of arguments for 'scan' command".to_vec())
        );
    }
}
