use std::time::{Instant, SystemTime, UNIX_EPOCH};

use super::{BlockingSpec, Outcome, ParseError, arity_error};
use crate::{
    reply::Reply,
    store::{Deadline, Store, TimeUnit, Update, Wait},
    value::End,
};

/// `BLPOP key [key ...] timeout`
pub(crate) struct BLPop {
    keys: Vec<Vec<u8>>,
    /// In milliseconds, positive. `None` waits forever.
    timeout: Option<i64>,
}

impl BlockingSpec for BLPop {
    const NAME: &'static [u8] = b"BLPOP";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let (keys, timeout) = parse_blocking_pop(args, Self::NAME)?;
        Ok(Self { keys, timeout })
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Outcome, Reply> {
        blocking_pop(store, self.keys, self.timeout, End::Left, now)
    }
}

/// Splits the arguments of BLPOP / BRPOP into at least one key and the timeout, the last
/// argument. The timeout is checked here, so a bad one is reported before any key is looked at.
pub(super) fn parse_blocking_pop(
    mut args: Vec<Vec<u8>>,
    name: &[u8],
) -> Result<(Vec<Vec<u8>>, Option<i64>), ParseError> {
    let timeout = match args.pop() {
        Some(timeout) if !args.is_empty() => timeout,
        _ => return Err(arity_error(name)),
    };
    Ok((args, parse_timeout(&timeout)?))
}

/// Pops from `end` of the first key, left to right, that holds a list, and replies with the
/// key and the element. If none does, the client waits for one (see `Waiters::add`).
/// BLPOP and BRPOP only decide the end.
///
/// A key of another type stops the search with WRONGTYPE, even if a later key holds a list:
/// real Redis checks the keys in the same order.
pub(super) fn blocking_pop(
    store: &mut Store,
    mut keys: Vec<Vec<u8>>,
    timeout: Option<i64>,
    end: End,
    now: Instant,
) -> Result<Outcome, Reply> {
    let mut ready = None;
    for (index, key) in keys.iter().enumerate() {
        if let Some(value) = store.get(key, now) {
            value.as_list()?;
            ready = Some(index);
            break;
        }
    }
    let Some(index) = ready else {
        // A timeout too far ahead for `Instant` to hold is as good as waiting forever.
        let deadline =
            timeout.and_then(|millis| Deadline::after(millis, TimeUnit::Milliseconds, now));
        return Ok(Outcome::Wait(Wait {
            keys,
            end,
            deadline,
        }));
    };
    let key = keys.swap_remove(index);
    // A copy of the key: the store keeps its own, and the reply needs one too.
    // Always a change: the key was picked for holding a list, and a list is never empty.
    let element = store.update_list(key.clone(), now, |list| Update::Changed(list.pop(end)))?;
    Ok(Outcome::Reply(match element {
        Some(element) => served(key, element),
        // Cannot happen: a list in the store is never empty.
        None => Reply::NullArray,
    }))
}

/// What BLPOP / BRPOP reply with when they get an element, at once or after waiting.
fn served(key: Vec<u8>, element: Vec<u8>) -> Reply {
    Reply::Array(vec![Reply::Bulk(key), Reply::Bulk(element)])
}

/// Hands elements to the clients waiting on keys that got a list, each key's longest-waiting
/// client first, one element each, until the list or the waiters run out. Runs after every
/// command (after a whole EXEC, not each command in it), as in real Redis, so a command's
/// own reply (say, RPUSH's new length) is from before the waiters took their elements.
pub(super) fn serve_waiters(store: &mut Store, now: Instant) {
    while let Some(key) = store.clients().take_ready_key() {
        while let Some(end) = store.clients().waiters.next_end(&key) {
            // Stops when the list runs out. `Err` cannot happen: the key was just given a list.
            let Ok(Some(element)) = store.update_list(key.clone(), now, |list| {
                let element = list.pop(end);
                Update::changed_if(element.is_some(), element)
            }) else {
                break;
            };
            let Some(respond) = store.clients().waiters.take_next(&key) else {
                break;
            };
            // `send` fails when the client is gone (it disconnected while waiting) and hands
            // the reply back. The element goes back where it came from, for the next waiter.
            if let Err(Reply::Array(mut pair)) = respond.send(served(key.clone(), element))
                && let Some(Reply::Bulk(element)) = pair.pop()
            {
                let _ = store.update_list(key.clone(), now, |list| {
                    list.push(end, element);
                    Update::Changed(())
                });
            }
        }
    }
}

/// Replies with a null array to every waiting client whose deadline has passed.
pub(crate) fn time_out_waiters(store: &mut Store, now: Instant) {
    for respond in store.clients().waiters.take_timed_out(now) {
        // Fails only if the client is gone too; then there is nobody to tell.
        let _ = respond.send(Reply::NullArray);
    }
}

/// Reads a timeout in seconds the way Redis does: a float, rounded up to whole
/// milliseconds, where 0 means "wait forever".
fn parse_timeout(bytes: &[u8]) -> Result<Option<i64>, Reply> {
    let seconds =
        parse_float(bytes).ok_or_else(|| timeout_error("timeout is not a float or out of range"))?;
    let millis = seconds * 1000.0;
    if millis > i64::MAX as f64 {
        return Err(timeout_error("timeout is out of range"));
    }
    // `as` saturates rather than wrapping: -inf becomes i64::MIN, a negative timeout.
    let millis = millis.ceil() as i64;
    if millis < 0 {
        return Err(timeout_error("timeout is negative"));
    }
    if millis == 0 {
        return Ok(None);
    }
    // Real Redis turns the timeout into a wall-clock time in milliseconds since 1970, and
    // refuses one that would not fit in an i64.
    let since_1970 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX));
    if millis > i64::MAX - since_1970 {
        return Err(timeout_error("timeout is out of range"));
    }
    Ok(Some(millis))
}

fn timeout_error(message: &str) -> Reply {
    Reply::Error(format!("ERR {message}").into_bytes())
}

/// Real Redis refuses a float argument this long without reading it (`MAX_LONG_DOUBLE_CHARS`).
const MAX_FLOAT_LEN: usize = 5 * 1024;

/// A float in the forms Redis accepts (its `string2ld`, which calls C's `strtold`): decimal
/// (`1.5`, `.5`, `2e3`), hexadecimal (`0x10`, `0x1.8p1`), or `inf` / `infinity`, each with
/// an optional sign. `None` for anything else: spaces, `nan`, and a number too large to hold
/// or so small that it would become 0.
fn parse_float(bytes: &[u8]) -> Option<f64> {
    if bytes.len() >= MAX_FLOAT_LEN {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    // Rust would accept a second sign below (`+-1`); C does not.
    if unsigned.starts_with(['+', '-']) {
        return None;
    }
    let hex = unsigned
        .strip_prefix("0x")
        .or_else(|| unsigned.strip_prefix("0X"));
    let (magnitude, mantissa) = match hex {
        Some(hex) => parse_hex_float(hex)?,
        None => (
            unsigned.parse::<f64>().ok()?,
            unsigned.split(['e', 'E']).next().unwrap_or(unsigned),
        ),
    };
    if magnitude.is_nan() {
        return None;
    }
    // C reports these two as out of range; Rust quietly returns infinity or 0.
    let infinity_word =
        unsigned.eq_ignore_ascii_case("inf") || unsigned.eq_ignore_ascii_case("infinity");
    if magnitude.is_infinite() && !infinity_word {
        return None;
    }
    let nonzero_digit = mantissa
        .bytes()
        .any(|byte| byte.is_ascii_hexdigit() && byte != b'0');
    if magnitude == 0.0 && nonzero_digit {
        return None;
    }
    Some(if text.starts_with('-') {
        -magnitude
    } else {
        magnitude
    })
}

/// The part after `0x`: hex digits with an optional `.`, then an optional power of two
/// (`p` and a decimal exponent). Returns the value and the digits, without the exponent.
fn parse_hex_float(hex: &str) -> Option<(f64, &str)> {
    let (mantissa, exponent) = match hex.split_once(['p', 'P']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i32>().ok()?),
        None => (hex, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let mut value = 0.0;
    for digit in whole.chars().chain(fraction.chars()) {
        value = value * 16.0 + f64::from(digit.to_digit(16)?);
    }
    // Each digit after the point is worth 2^-4 less than the one before it.
    let fraction_len = i32::try_from(fraction.len()).ok()?;
    Some((value * 2f64.powi(exponent - 4 * fraction_len), mantissa))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::sync::oneshot::{self, error::TryRecvError};

    use super::*;
    use crate::command::{reply_for, reply_in};

    #[test]
    fn floats_are_read_like_c_strtold() {
        assert_eq!(parse_float(b"1"), Some(1.0));
        assert_eq!(parse_float(b"+1.5"), Some(1.5));
        assert_eq!(parse_float(b"-.5"), Some(-0.5));
        assert_eq!(parse_float(b"1."), Some(1.0));
        assert_eq!(parse_float(b"2e3"), Some(2000.0));
        assert_eq!(parse_float(b"0x10"), Some(16.0));
        assert_eq!(parse_float(b"0X1.8p1"), Some(3.0));
        assert_eq!(parse_float(b"-0x.8"), Some(-0.5));
        assert_eq!(parse_float(b"INF"), Some(f64::INFINITY));
        assert_eq!(parse_float(b"-infinity"), Some(f64::NEG_INFINITY));
        for bad in [
            &b""[..],
            b" 1",
            b"1 ",
            b"+-1",
            b"abc",
            b"1e",
            b"0x",
            b"0x1p",
            b"0xg",
            b"nan",
            b"1e400",
            b"1e-400",
            b"0x1p-2000",
        ] {
            assert_eq!(parse_float(bad), None, "{}", bad.escape_ascii());
        }
        // Zero written as zero is fine; only a nonzero number rounding to 0 is refused.
        assert_eq!(parse_float(b"0e-400"), Some(0.0));
        assert_eq!(parse_float(&[b'1'; MAX_FLOAT_LEN]), None);
    }

    #[test]
    fn timeout_is_rounded_up_to_milliseconds_and_zero_waits_forever() {
        assert_eq!(parse_timeout(b"0"), Ok(None));
        assert_eq!(parse_timeout(b"0.0001"), Ok(Some(1)));
        assert_eq!(parse_timeout(b"1.5"), Ok(Some(1500)));
        // Rounds up to -0, which is 0.
        assert_eq!(parse_timeout(b"-0.0001"), Ok(None));
    }

    #[test]
    fn bad_timeouts_get_real_redis_messages() {
        let error = |message: &str| Reply::Error(format!("ERR {message}").into_bytes());
        let not_float = error("timeout is not a float or out of range");
        let out_of_range = error("timeout is out of range");
        let negative = error("timeout is negative");
        for name in [&b"BLPOP"[..], b"BRPOP"] {
            assert_eq!(reply_for(&[name, b"k", b"abc"]), not_float);
            assert_eq!(reply_for(&[name, b"k", b"1e400"]), not_float);
            assert_eq!(reply_for(&[name, b"k", b"inf"]), out_of_range);
            assert_eq!(reply_for(&[name, b"k", b"9223372036854775"]), out_of_range);
            assert_eq!(reply_for(&[name, b"k", b"-1"]), negative);
            assert_eq!(reply_for(&[name, b"k", b"-inf"]), negative);
        }
    }

    #[test]
    fn a_bad_timeout_is_reported_before_a_wrong_type_key() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"SET", b"s", b"v"]);
        assert_eq!(
            reply_in(&mut store, &[b"BLPOP", b"s", b"x"]),
            Reply::Error(b"ERR timeout is not a float or out of range".to_vec())
        );
    }

    #[test]
    fn pops_from_the_first_key_that_holds_a_list() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"RPUSH", b"b", b"1", b"2"]);
        reply_in(&mut store, &[b"RPUSH", b"c", b"x"]);
        assert_eq!(
            reply_in(&mut store, &[b"BLPOP", b"a", b"b", b"c", b"0"]),
            Reply::Array(vec![Reply::Bulk(b"b".to_vec()), Reply::Bulk(b"1".to_vec())])
        );
        assert_eq!(
            reply_in(&mut store, &[b"brpop", b"a", b"b", b"c", b"0"]),
            Reply::Array(vec![Reply::Bulk(b"b".to_vec()), Reply::Bulk(b"2".to_vec())])
        );
        // `b` lost its last element, so it is gone and `c` comes next.
        assert_eq!(reply_in(&mut store, &[b"EXISTS", b"b"]), Reply::Integer(0));
        assert_eq!(
            reply_in(&mut store, &[b"BLPOP", b"a", b"b", b"c", b"0"]),
            Reply::Array(vec![Reply::Bulk(b"c".to_vec()), Reply::Bulk(b"x".to_vec())])
        );
    }

    #[test]
    fn a_wrong_type_key_before_a_list_is_an_error() {
        let mut store = Store::default();
        reply_in(&mut store, &[b"SET", b"s", b"v"]);
        reply_in(&mut store, &[b"RPUSH", b"l", b"a"]);
        let wrong_type = Reply::Error(
            b"WRONGTYPE Operation against a key holding the wrong kind of value".to_vec(),
        );
        assert_eq!(reply_in(&mut store, &[b"BLPOP", b"s", b"l", b"0"]), wrong_type);
        // After the list, the string is never looked at.
        assert_eq!(
            reply_in(&mut store, &[b"BLPOP", b"l", b"s", b"0"]),
            Reply::Array(vec![Reply::Bulk(b"l".to_vec()), Reply::Bulk(b"a".to_vec())])
        );
    }

    #[test]
    fn needs_a_key_and_a_timeout() {
        for (name, lower) in [(&b"BLPOP"[..], "blpop"), (b"BRPOP", "brpop")] {
            let wrong = Reply::Error(
                format!("ERR wrong number of arguments for '{lower}' command").into_bytes(),
            );
            assert_eq!(reply_for(&[name]), wrong);
            assert_eq!(reply_for(&[name, b"0"]), wrong);
        }
    }

    /// Makes a client wait on `keys` from `end`, and returns where its reply will arrive.
    fn wait(
        store: &mut Store,
        keys: &[&[u8]],
        end: End,
        deadline: Option<Deadline>,
    ) -> oneshot::Receiver<Reply> {
        let (respond, reply) = oneshot::channel();
        let keys = keys.iter().map(|key| key.to_vec()).collect();
        store.clients().waiters.add(
            Wait {
                keys,
                end,
                deadline,
            },
            respond,
        );
        reply
    }

    fn served(key: &[u8], element: &[u8]) -> Result<Reply, TryRecvError> {
        Ok(Reply::Array(vec![
            Reply::Bulk(key.to_vec()),
            Reply::Bulk(element.to_vec()),
        ]))
    }

    #[test]
    fn waiters_are_served_in_arrival_order_one_element_each() {
        let mut store = Store::default();
        let mut first = wait(&mut store, &[b"q"], End::Left, None);
        let mut second = wait(&mut store, &[b"q"], End::Left, None);
        // The reply is the length before the waiters took their elements, as in real Redis.
        assert_eq!(
            reply_in(&mut store, &[b"RPUSH", b"q", b"x", b"y", b"z"]),
            Reply::Integer(3)
        );
        assert_eq!(first.try_recv(), served(b"q", b"x"));
        assert_eq!(second.try_recv(), served(b"q", b"y"));
        assert_eq!(
            reply_in(&mut store, &[b"LRANGE", b"q", b"0", b"-1"]),
            Reply::Array(vec![Reply::Bulk(b"z".to_vec())])
        );
    }

    #[test]
    fn a_waiter_takes_from_its_own_end_and_an_emptied_list_is_removed() {
        let mut store = Store::default();
        let mut right = wait(&mut store, &[b"q"], End::Right, None);
        let mut left = wait(&mut store, &[b"q"], End::Left, None);
        reply_in(&mut store, &[b"RPUSH", b"q", b"a", b"b"]);
        assert_eq!(right.try_recv(), served(b"q", b"b"));
        assert_eq!(left.try_recv(), served(b"q", b"a"));
        assert_eq!(reply_in(&mut store, &[b"EXISTS", b"q"]), Reply::Integer(0));
    }

    #[test]
    fn a_waiter_on_several_keys_is_served_once() {
        let mut store = Store::default();
        let mut reply = wait(&mut store, &[b"a", b"b"], End::Left, None);
        reply_in(&mut store, &[b"RPUSH", b"b", b"x"]);
        assert_eq!(reply.try_recv(), served(b"b", b"x"));
        reply_in(&mut store, &[b"RPUSH", b"a", b"y"]);
        assert_eq!(reply_in(&mut store, &[b"LLEN", b"a"]), Reply::Integer(1));
    }

    #[test]
    fn a_departed_waiter_leaves_the_element_for_the_next() {
        let mut store = Store::default();
        drop(wait(&mut store, &[b"q"], End::Left, None));
        let mut next = wait(&mut store, &[b"q"], End::Left, None);
        reply_in(&mut store, &[b"RPUSH", b"q", b"x"]);
        assert_eq!(next.try_recv(), served(b"q", b"x"));

        // With nobody left to take it, the element stays in the list.
        drop(wait(&mut store, &[b"q"], End::Left, None));
        reply_in(&mut store, &[b"RPUSH", b"q", b"y"]);
        assert_eq!(reply_in(&mut store, &[b"LLEN", b"q"]), Reply::Integer(1));
    }

    #[test]
    fn a_waiter_times_out_with_a_null_array_at_its_deadline() {
        let now = Instant::now();
        let deadline = Deadline::after(1, TimeUnit::Seconds, now);
        let mut store = Store::default();
        let mut reply = wait(&mut store, &[b"q"], End::Left, deadline);
        assert_eq!(store.clients().waiters.next_deadline(), deadline);

        time_out_waiters(&mut store, now + Duration::from_millis(999));
        assert_eq!(reply.try_recv(), Err(TryRecvError::Empty));
        time_out_waiters(&mut store, now + Duration::from_secs(1));
        assert_eq!(reply.try_recv(), Ok(Reply::NullArray));
        assert_eq!(store.clients().waiters.next_deadline(), None);
        // Timed out means no longer waiting: a later push is not taken.
        reply_in(&mut store, &[b"RPUSH", b"q", b"x"]);
        assert_eq!(reply_in(&mut store, &[b"LLEN", b"q"]), Reply::Integer(1));
    }

    #[test]
    fn a_served_waiter_no_longer_times_out() {
        let mut store = Store::default();
        let deadline = Deadline::after(10, TimeUnit::Seconds, Instant::now());
        let mut reply = wait(&mut store, &[b"q"], End::Left, deadline);
        reply_in(&mut store, &[b"RPUSH", b"q", b"x"]);
        assert_eq!(reply.try_recv(), served(b"q", b"x"));
        assert_eq!(store.clients().waiters.next_deadline(), None);
    }

    #[test]
    fn departed_waiters_are_forgotten() {
        let mut store = Store::default();
        let deadline = Deadline::after(10, TimeUnit::Seconds, Instant::now());
        drop(wait(&mut store, &[b"q"], End::Left, deadline));
        store.clients().waiters.remove_departed();
        assert_eq!(store.clients().waiters.next_deadline(), None);
    }
}
