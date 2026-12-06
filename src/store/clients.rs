use std::collections::VecDeque;

use super::{Observer, waiters::Waiters, watchers::Watchers};
use crate::value::Value;

/// What the store knows about clients, as opposed to keys: who waits for a list (BLPOP)
/// and who watches which keys (WATCH). It hears about every write as the keyspace's
/// observer, which is the only link between the two.
#[derive(Default)]
pub(crate) struct Clients {
    pub(crate) waiters: Waiters,
    pub(crate) watchers: Watchers,
    /// Keys that got a list while someone waited on them, oldest first, not yet served.
    ready_keys: VecDeque<Vec<u8>>,
}

impl Clients {
    /// The oldest key that got a list while clients waited on it, if any is left to serve.
    pub(crate) fn take_ready_key(&mut self) -> Option<Vec<u8>> {
        self.ready_keys.pop_front()
    }
}

impl Observer for Clients {
    fn touched(&mut self, key: &[u8]) {
        self.watchers.touch(key);
    }

    /// Only a new list can serve waiters. A list that already existed has nobody waiting
    /// on it: a client that came while it held elements took one instead of waiting, and a
    /// list's arrival serves the waiters until either they or the elements run out.
    fn created(&mut self, key: &[u8], value: &Value) {
        if matches!(value, Value::List(_)) && self.waiters.is_waited_on(key) {
            self.ready_keys.push_back(key.to_vec());
        }
    }
}
