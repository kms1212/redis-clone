//! MULTI / EXEC / DISCARD / WATCH: what the store's task does for them. What a connection
//! does between MULTI and EXEC (queueing) is in `client`.

use std::time::Instant;

use super::{Command, Outcome, blpop, wrong_args_reply};
use crate::{
    reply::Reply,
    store::{ClientId, Store},
};

/// A transaction command. These change what the connection does with the commands after
/// them, so the connection handles them (`client`), not the store's task. Only their
/// effect on the store (watching keys, running the queue) is sent there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Control {
    Multi,
    Exec,
    Discard,
    Watch,
}

impl Control {
    /// `None` if `name` is not a transaction command. Any case, like every command name.
    pub(crate) fn from_name(name: &[u8]) -> Option<Self> {
        [Self::Multi, Self::Exec, Self::Discard, Self::Watch]
            .into_iter()
            .find(|control| name.eq_ignore_ascii_case(control.name()))
    }

    fn name(self) -> &'static [u8] {
        match self {
            Self::Multi => b"MULTI",
            Self::Exec => b"EXEC",
            Self::Discard => b"DISCARD",
            Self::Watch => b"WATCH",
        }
    }

    /// Checks the argument count against the arity: WATCH takes one key or more, the
    /// others nothing. The error is the reply to send.
    pub(crate) fn check_args(self, args: &[Vec<u8>]) -> Result<(), Reply> {
        let fits = match self {
            Self::Watch => !args.is_empty(),
            Self::Multi | Self::Exec | Self::Discard => args.is_empty(),
        };
        if fits {
            Ok(())
        } else {
            Err(wrong_args_reply(self.name()))
        }
    }
}

/// A command waiting in a transaction. `Err` holds an error that real Redis finds only when
/// the command runs (`ParseError::Invalid`): it becomes that command's part of EXEC's reply.
pub(crate) type Queued = Result<Command, Reply>;

/// Runs `client`'s queued commands one after another, with nothing in between: this task
/// runs one request at a time, and EXEC is a single request. Replies with one array holding
/// each command's reply, or a null array, running nothing, if a key `client` watches was
/// written since WATCH. Either way `client` watches nothing afterwards.
///
/// There is no rollback, as in real Redis: a command that fails leaves its error in the
/// array, and the commands before and after it still take effect.
pub(crate) fn exec(
    store: &mut Store,
    client: ClientId,
    queued: Vec<Queued>,
    now: Instant,
) -> Reply {
    let broken = store.watch_broken(client, now);
    store.clients().watchers.unwatch(client);
    if broken {
        return Reply::NullArray;
    }
    let replies = queued
        .into_iter()
        .map(
            |command| match command.map(|command| command.run(store, now)) {
                Ok(Outcome::Reply(reply)) | Err(reply) => reply,
                // Nothing waits inside a transaction: BLPOP replies as if its time ran out.
                Ok(Outcome::Wait(_)) => Reply::NullArray,
            },
        )
        .collect();
    // Once, after every command, as in real Redis: a client waiting on a list pushed to
    // inside the transaction takes its element only now, so the transaction's own commands
    // (LLEN, say) still see it.
    blpop::serve_waiters(store, now);
    Reply::Array(replies)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::command::{reply_at, reply_in};

    /// Splits a command line on spaces, like a difftest case.
    fn words(line: &str) -> Vec<&[u8]> {
        line.split(' ').map(str::as_bytes).collect()
    }

    fn queue(lines: &[&str]) -> Vec<Queued> {
        lines
            .iter()
            .map(|line| {
                let frame = words(line);
                let args = frame[1..].iter().map(|arg| arg.to_vec()).collect();
                Command::parse(frame[0], args).map_err(|error| error.into_reply())
            })
            .collect()
    }

    #[test]
    fn only_writes_that_change_something_break_a_watch() {
        // (set up, then write from another client, then whether EXEC is refused). Each row
        // was checked against real Redis 8.
        let cases = [
            ("SET k 1", "SET k 1", true),
            ("SET k 1", "SET k 2 NX", false),
            ("SET k 1", "INCRBY k 0", true),
            ("SET k 1", "DEL k", true),
            ("SET k 1", "DEL other", false),
            ("SET k 1", "GET k", false),
            ("SET k 1", "EXPIRE k 100", true),
            ("SET k 1", "EXPIRE k -1", true),
            ("SET k 1", "PERSIST k", false),
            ("SET k 1 EX 100", "PERSIST k", true),
            ("SET k 1", "FLUSHALL", true),
            ("SET other 1", "FLUSHALL", false),
            ("SET k 1", "HDEL k f", false),
            ("HSET k f 1", "HSET k f 1", true),
            ("HSET k f 1", "HDEL k nofield", false),
            ("HSET k f 1", "HDEL k f", true),
            ("HSET k f 1", "HINCRBY k f 1", true),
            ("HSET k f x", "HINCRBY k f 1", false),
            ("LPUSH k a", "RPUSH k b", true),
            ("LPUSH k a", "LPOP k", true),
            ("LPUSH k a", "LRANGE k 0 -1", false),
            ("SET other 1", "LPOP k", false),
            ("SET other 1", "SET k 1", true),
            ("SET other 1", "RPUSH k a", true),
            ("SET other 1", "HSET k f 1", true),
        ];
        let now = Instant::now();
        for (setup, write, broken) in cases {
            let mut store = Store::default();
            let client = store.clients().watchers.new_client();
            reply_at(&mut store, now, &words(setup));
            store.watch(client, vec![b"k".to_vec()], now);
            reply_at(&mut store, now, &words(write));
            assert_eq!(
                exec(&mut store, client, Vec::new(), now) == Reply::NullArray,
                broken,
                "{setup} / {write}"
            );
        }
    }

    #[test]
    fn a_key_that_expires_while_watched_breaks_the_watch_one_already_expired_does_not() {
        let now = Instant::now();
        let later = now + Duration::from_secs(1);
        let mut store = Store::default();
        let client = store.clients().watchers.new_client();
        reply_at(&mut store, now, &words("SET k 1 PX 500"));
        store.watch(client, vec![b"k".to_vec()], now);
        // Nothing has removed it yet: EXEC itself has to notice.
        assert_eq!(
            exec(&mut store, client, Vec::new(), later),
            Reply::NullArray
        );

        // Removed by the expiry cycle before EXEC: the removal is what breaks the watch.
        reply_at(&mut store, now, &words("SET k 1 PX 500"));
        store.watch(client, vec![b"k".to_vec()], now);
        store.remove_expired(later);
        assert_eq!(
            exec(&mut store, client, Vec::new(), later),
            Reply::NullArray
        );

        reply_at(&mut store, now, &words("SET k 1 PX 500"));
        store.watch(client, vec![b"k".to_vec()], later);
        assert_eq!(
            exec(&mut store, client, Vec::new(), later),
            Reply::Array(Vec::new())
        );
    }

    #[test]
    fn exec_forgets_the_watched_keys_either_way() {
        let now = Instant::now();
        let mut store = Store::default();
        let client = store.clients().watchers.new_client();
        for write_first in [false, true] {
            store.watch(client, vec![b"k".to_vec()], now);
            if write_first {
                reply_in(&mut store, &words("SET k 1"));
            }
            exec(&mut store, client, Vec::new(), now);
            reply_in(&mut store, &words("SET k 2"));
            assert_eq!(
                exec(&mut store, client, Vec::new(), now),
                Reply::Array(Vec::new())
            );
        }
    }

    #[test]
    fn exec_runs_everything_and_rolls_nothing_back() {
        let now = Instant::now();
        let mut store = Store::default();
        let client = store.clients().watchers.new_client();
        let queued = queue(&[
            "SET a 1",
            "LPUSH a x",
            "SET b 2 BADOPTION",
            "INCR a",
            "BLPOP nothing 0",
        ]);
        assert_eq!(
            exec(&mut store, client, queued, now),
            Reply::Array(vec![
                Reply::Simple("OK"),
                Reply::Error(
                    b"WRONGTYPE Operation against a key holding the wrong kind of value".to_vec()
                ),
                Reply::Error(b"ERR syntax error".to_vec()),
                Reply::Integer(2),
                // Inside a transaction BLPOP does not wait, even with no timeout.
                Reply::NullArray,
            ])
        );
        assert_eq!(
            reply_in(&mut store, &words("GET a")),
            Reply::Bulk(b"2".to_vec())
        );
    }

    #[test]
    fn a_refused_watch_runs_nothing() {
        let now = Instant::now();
        let mut store = Store::default();
        let client = store.clients().watchers.new_client();
        store.watch(client, vec![b"k".to_vec()], now);
        reply_in(&mut store, &words("SET k 1"));
        assert_eq!(
            exec(&mut store, client, queue(&["SET a 1"]), now),
            Reply::NullArray
        );
        assert_eq!(reply_in(&mut store, &words("EXISTS a")), Reply::Integer(0));
    }

    #[test]
    fn names_match_in_any_case_and_only_transaction_commands() {
        assert_eq!(Control::from_name(b"multi"), Some(Control::Multi));
        assert_eq!(Control::from_name(b"ExEc"), Some(Control::Exec));
        assert_eq!(Control::from_name(b"DISCARD"), Some(Control::Discard));
        assert_eq!(Control::from_name(b"watch"), Some(Control::Watch));
        assert_eq!(Control::from_name(b"UNWATCH"), None);
        assert_eq!(Control::from_name(b"GET"), None);
    }

    #[test]
    fn watch_needs_a_key_and_the_others_take_nothing() {
        let wrong = |name: &str| {
            Err(Reply::Error(
                format!("ERR wrong number of arguments for '{name}' command").into_bytes(),
            ))
        };
        let key = [b"k".to_vec()];
        assert_eq!(Control::Watch.check_args(&key), Ok(()));
        assert_eq!(Control::Watch.check_args(&[]), wrong("watch"));
        assert_eq!(Control::Multi.check_args(&[]), Ok(()));
        assert_eq!(Control::Multi.check_args(&key), wrong("multi"));
        assert_eq!(Control::Exec.check_args(&key), wrong("exec"));
        assert_eq!(Control::Discard.check_args(&key), wrong("discard"));
    }
}
