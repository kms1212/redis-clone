//! Command dispatch. This module looks commands up by name and runs them, but never looks
//! at a command's arguments: each command module owns its own type, parsing, and execution.

use std::{collections::HashMap, sync::LazyLock, time::Instant};

use crate::{
    reply::Reply,
    store::{Store, Wait},
    value::WrongType,
};

pub(crate) use blpop::time_out_waiters;
pub(crate) use transaction::{Control, Queued, exec};

mod glob;
mod transaction;

/// What running a command leads to.
pub(crate) enum Outcome {
    /// A reply to send back right away. Every command but BLPOP / BRPOP ends here.
    Reply(Reply),
    /// No reply yet: the client waits in the store until it is served or times out.
    Wait(Wait),
}

/// Why a command's arguments were not accepted. Both hold the error reply for the client;
/// they differ in when real Redis finds the problem, which matters inside MULTI.
pub(crate) enum ParseError {
    /// Found before the command runs: an unknown name, or an argument count outside the
    /// command's arity (`COMMAND INFO`). Inside MULTI the command is not queued, and the
    /// transaction fails.
    Refused(Reply),
    /// Found only when the command runs: anything else, including a count that fits the
    /// arity but is still wrong (HSET with a field left without a value). Inside MULTI the
    /// command is queued, and the error is its part of EXEC's reply.
    Invalid(Reply),
}

impl ParseError {
    pub(crate) fn into_reply(self) -> Reply {
        match self {
            Self::Refused(reply) | Self::Invalid(reply) => reply,
        }
    }
}

/// Lets `?` pass on an error reply from a helper (an integer that does not parse, say):
/// every such problem is found when the command runs.
impl From<Reply> for ParseError {
    fn from(reply: Reply) -> Self {
        Self::Invalid(reply)
    }
}

/// What every command module provides, except a blocking one (see `BlockingSpec`).
trait CommandSpec: Sized {
    /// Uppercase name, as looked up in the table.
    const NAME: &'static [u8];
    /// Validates the arguments (the command name excluded). On failure, returns the error
    /// reply to send back to the client.
    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError>;
    /// Consumes the command so its arguments can move into the reply or the store.
    ///
    /// `now` is read once per command by the caller, so a command sees a single "now" from
    /// start to finish (real Redis does the same) and tests can pass any time they like.
    ///
    /// `Err` holds the error reply to send back, as in `parse`, so a failing step can leave
    /// with `?`. Either way the client gets exactly one reply.
    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply>;
}

/// What a blocking command module provides: the same as `CommandSpec`, except that
/// `execute` may keep the client waiting instead of replying.
trait BlockingSpec: Sized {
    const NAME: &'static [u8];
    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError>;
    fn execute(self, store: &mut Store, now: Instant) -> Result<Outcome, Reply>;
}

/// Parses into a `Command`: one entry per command in the lookup table.
type Parser = fn(Vec<Vec<u8>>) -> Result<Command, ParseError>;

/// Longest command name the table may hold. A longer name cannot be a known command.
const MAX_NAME_LEN: usize = 16;

/// Generates everything that lists every command: the `mod` declarations, the `Command`
/// enum, the lookup table, and `execute`. A new command is one line in the invocation below
/// plus its own module: under `replying` if it implements `CommandSpec`, under `blocking`
/// if it implements `BlockingSpec`.
macro_rules! commands {
    (
        replying: $($module:ident::$command:ident),+ $(,)?;
        blocking: $($blocking_module:ident::$blocking:ident),+ $(,)?
    ) => {
        $(mod $module;)+
        $(mod $blocking_module;)+

        /// A parsed command, ready to execute.
        pub(crate) enum Command {
            $($command($module::$command),)+
            $($blocking($blocking_module::$blocking),)+
        }

        /// Uppercase command name → parser. Built once, the first time a command arrives.
        static COMMANDS: LazyLock<HashMap<&'static [u8], Parser>> = LazyLock::new(|| {
            HashMap::from([
                $((
                    <$module::$command as CommandSpec>::NAME,
                    // A closure that captures nothing coerces to a plain function pointer.
                    (|args: Vec<Vec<u8>>| {
                        <$module::$command as CommandSpec>::parse(args).map(Command::$command)
                    }) as Parser,
                ),)+
                $((
                    <$blocking_module::$blocking as BlockingSpec>::NAME,
                    (|args: Vec<Vec<u8>>| {
                        <$blocking_module::$blocking as BlockingSpec>::parse(args)
                            .map(Command::$blocking)
                    }) as Parser,
                ),)+
            ])
        });

        impl Command {
            /// Runs the command alone. Clients waiting on a key it gave a list are not
            /// served yet: see `execute`.
            fn run(self, store: &mut Store, now: Instant) -> Outcome {
                let result = match self {
                    $(Self::$command(command) => command.execute(store, now).map(Outcome::Reply),)+
                    $(Self::$blocking(command) => command.execute(store, now),)+
                };
                // Success or failure, an error reply is still a reply.
                match result {
                    Ok(outcome) => outcome,
                    Err(reply) => Outcome::Reply(reply),
                }
            }
        }
    };
}

commands! {
    replying:
        ping::Ping,
        echo::Echo,
        set::Set,
        get::Get,
        del::Del,
        exists::Exists,
        expire::Expire,
        ttl::Ttl,
        persist::Persist,
        dbsize::DbSize,
        flushall::FlushAll,
        incrby::IncrBy,
        incr::Incr,
        decr::Decr,
        decrby::DecrBy,
        lpush::LPush,
        rpush::RPush,
        llen::LLen,
        lpop::LPop,
        rpop::RPop,
        lrange::LRange,
        hset::HSet,
        hget::HGet,
        hgetall::HGetAll,
        hdel::HDel,
        hincrby::HIncrBy,
        keys::Keys,
        key_type::Type,
        scan::Scan;
    blocking:
        blpop::BLPop,
        brpop::BRPop,
}

impl Command {
    pub(crate) fn execute(self, store: &mut Store, now: Instant) -> Outcome {
        let outcome = self.run(store, now);
        // Clients waiting on a key that this command gave a list take their elements now
        // that it is done. EXEC does this once, after all of its commands (`transaction`).
        blpop::serve_waiters(store, now);
        outcome
    }

    pub(crate) fn parse(name: &[u8], args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let mut buffer = [0; MAX_NAME_LEN];
        match uppercase(name, &mut buffer).and_then(|key| COMMANDS.get(key)) {
            Some(parse) => parse(args),
            None => Err(ParseError::Refused(unknown_command_reply(name, &args))),
        }
    }
}

/// Writes `name` in uppercase into `buffer` and returns that part, so looking a command up
/// allocates nothing. `None` if the name is too long to be any known command.
fn uppercase<'a>(name: &[u8], buffer: &'a mut [u8; MAX_NAME_LEN]) -> Option<&'a [u8]> {
    let upper = buffer.get_mut(..name.len())?;
    upper.copy_from_slice(name);
    upper.make_ascii_uppercase();
    Some(upper)
}

/// Real Redis uses the same message for every command, with the lowercase command name.
fn wrong_args_reply(name: &[u8]) -> Reply {
    command_error(b"ERR wrong number of arguments for ", name)
}

/// For an argument count outside the command's arity.
fn arity_error(name: &[u8]) -> ParseError {
    ParseError::Refused(wrong_args_reply(name))
}

/// The argument of a command that takes exactly one (a key, or ECHO's message).
fn one_arg(args: Vec<Vec<u8>>, name: &[u8]) -> Result<Vec<u8>, ParseError> {
    let mut args = args.into_iter();
    match (args.next(), args.next()) {
        (Some(arg), None) => Ok(arg),
        _ => Err(arity_error(name)),
    }
}

/// The key and the rest of the arguments, at least one (LPUSH's elements, for example).
fn key_and_more(args: Vec<Vec<u8>>, name: &[u8]) -> Result<(Vec<u8>, Vec<Vec<u8>>), ParseError> {
    let mut args = args.into_iter();
    let Some(key) = args.next() else {
        return Err(arity_error(name));
    };
    let rest: Vec<_> = args.collect();
    if rest.is_empty() {
        return Err(arity_error(name));
    }
    Ok((key, rest))
}

/// For any argument that must be a Redis integer (see `Integer::parse`) and is not.
fn not_integer_reply() -> Reply {
    Reply::Error(b"ERR value is not an integer or out of range".to_vec())
}

/// For options that are unknown, repeated in a way the command forbids, or missing a value.
fn syntax_error_reply() -> Reply {
    Reply::Error(b"ERR syntax error".to_vec())
}

/// For an increment whose result does not fit in 64 bits.
fn overflow_reply() -> Reply {
    Reply::Error(b"ERR increment or decrement would overflow".to_vec())
}

/// What real Redis replies when a key holds another type than the command works on. Note
/// the prefix: WRONGTYPE, not ERR.
///
/// Being a `From` impl is what lets a command write `value.as_list()?`: `?` calls
/// `From::from` to turn the `WrongType` into the `Reply` that `execute` returns.
impl From<WrongType> for Reply {
    fn from(_: WrongType) -> Self {
        Self::Error(b"WRONGTYPE Operation against a key holding the wrong kind of value".to_vec())
    }
}

/// For an expire time that is an integer but out of range for the command.
fn invalid_expire_reply(name: &[u8]) -> Reply {
    command_error(b"ERR invalid expire time in ", name)
}

/// `<prefix>'<name>' command`: how real Redis names the command in its error messages.
fn command_error(prefix: &[u8], name: &[u8]) -> Reply {
    let mut message = prefix.to_vec();
    message.push(b'\'');
    message.extend(name.to_ascii_lowercase());
    message.extend_from_slice(b"' command");
    Reply::Error(message)
}

fn unknown_command_reply(name: &[u8], args: &[Vec<u8>]) -> Reply {
    // Built from raw bytes, not String: a non-UTF-8 name must be echoed back exactly as received.
    let mut message = b"ERR unknown command '".to_vec();
    message.extend_from_slice(name);
    message.push(b'\'');
    if !args.is_empty() {
        message.extend_from_slice(b", with args beginning with: ");
        for arg in args {
            // Real Redis appends a space after every argument, including the last one.
            message.push(b'\'');
            message.extend_from_slice(arg);
            message.extend_from_slice(b"' ");
        }
    }
    Reply::Error(message)
}

/// Test helper: runs one command against `store` and returns its reply.
#[cfg(test)]
pub(crate) fn reply_in(store: &mut Store, frame: &[&[u8]]) -> Reply {
    reply_at(store, Instant::now(), frame)
}

/// Test helper: like `reply_in`, but the command runs as if the time were `now`.
#[cfg(test)]
pub(crate) fn reply_at(store: &mut Store, now: Instant, frame: &[&[u8]]) -> Reply {
    let args = frame[1..].iter().map(|arg| arg.to_vec()).collect();
    match Command::parse(frame[0], args) {
        Ok(command) => match command.execute(store, now) {
            Outcome::Reply(reply) => reply,
            Outcome::Wait(_) => panic!("the command blocked; test it with a real connection"),
        },
        Err(error) => error.into_reply(),
    }
}

/// Test helper for commands that do not touch the store.
#[cfg(test)]
pub(crate) fn reply_for(frame: &[&[u8]]) -> Reply {
    reply_in(&mut Store::default(), frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_command_message_depends_on_args() {
        assert_eq!(
            reply_for(&[b"garbage"]),
            Reply::Error(b"ERR unknown command 'garbage'".to_vec())
        );
        assert_eq!(
            reply_for(&[b"NOPE", b"a", b"b"]),
            Reply::Error(
                b"ERR unknown command 'NOPE', with args beginning with: 'a' 'b' ".to_vec()
            )
        );
    }

    #[test]
    fn table_names_are_uppercase_and_fit_the_buffer() {
        // A lowercase or too-long entry would compile fine but never match.
        for name in COMMANDS.keys() {
            assert!(name.len() <= MAX_NAME_LEN, "{}", name.escape_ascii());
            assert_eq!(*name, name.to_ascii_uppercase(), "{}", name.escape_ascii());
        }
    }

    #[test]
    fn names_longer_than_the_buffer_are_unknown() {
        let long = [b'A'; MAX_NAME_LEN + 1];
        assert_eq!(
            reply_for(&[&long]),
            Reply::Error(
                format!("ERR unknown command '{}'", "A".repeat(MAX_NAME_LEN + 1)).into_bytes()
            )
        );
    }
}
