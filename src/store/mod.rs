//! The data and what reacts to it. `Keyspace` holds every key; `Clients` holds the clients
//! that wait on keys or watch them. The keyspace reports each write to `Clients` through
//! the `Observer` trait and knows nothing else about them.

mod clients;
mod deadline;
mod keyspace;
mod waiters;
mod watchers;

use std::time::Instant;

pub(crate) use clients::Clients;
pub(crate) use deadline::{Deadline, TimeUnit};
use keyspace::Observer;
pub(crate) use keyspace::{Keyspace, Update};
pub(crate) use waiters::Wait;
pub(crate) use watchers::ClientId;

/// The keyspace with the clients that react to it: what the store's task owns.
pub(crate) type Store = Keyspace<Clients>;

/// What needs both the keys and the clients.
impl Store {
    pub(crate) fn clients(&mut self) -> &mut Clients {
        self.observer_mut()
    }

    /// Makes `client`'s EXEC fail if any of `keys` is written before it.
    pub(crate) fn watch(&mut self, client: ClientId, keys: Vec<Vec<u8>>, now: Instant) {
        for key in keys {
            // Removes the key first if it has expired. Watching it after that is like
            // watching a missing key, so the removal must not count against this watch.
            self.contains(&key, now);
            self.clients().watchers.watch(client, key);
        }
    }

    /// Whether a key `client` watches was written since it started watching.
    pub(crate) fn watch_broken(&mut self, client: ClientId, now: Instant) -> bool {
        // A key that expired while watched breaks the watch too, as in real Redis, even if
        // nothing has removed it yet. Looking it up removes it, and the removal is a write.
        // A copy of the keys: looking them up needs `self` mutably.
        for key in self.clients().watchers.keys_of(client) {
            self.contains(&key, now);
        }
        self.clients().watchers.is_broken(client)
    }
}
