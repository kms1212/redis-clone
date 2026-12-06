use std::collections::{HashMap, HashSet};

/// Names one connection to the store, so the store can remember what it watches.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct ClientId(u64);

/// Which clients watch which keys (WATCH), and whose watch a write has broken.
///
/// A watch is listed both ways so each question is cheap: who watches this key
/// (`clients_of`, asked on every write) and what this client watches (`keys_of`, asked by
/// EXEC and UNWATCH). `unwatch` is the only way out, and it clears both, so a client is in
/// `clients_of[k]` exactly when `k` is in `keys_of[client]`.
#[derive(Default)]
pub(super) struct Watchers {
    /// Never reused, so a stale id cannot point at a newer client.
    next_id: u64,
    clients_of: HashMap<Vec<u8>, HashSet<ClientId>>,
    keys_of: HashMap<ClientId, HashSet<Vec<u8>>>,
    /// Clients one of whose keys was written since they watched it. Only clients that
    /// watch something are ever added.
    broken: HashSet<ClientId>,
}

impl Watchers {
    pub(super) fn new_client(&mut self) -> ClientId {
        let id = ClientId(self.next_id);
        self.next_id += 1;
        id
    }

    pub(super) fn watch(&mut self, client: ClientId, key: Vec<u8>) {
        // Each map owns its own copy of the key.
        self.clients_of
            .entry(key.clone())
            .or_default()
            .insert(client);
        self.keys_of.entry(client).or_default().insert(key);
    }

    /// Called on every write to `key`: whoever watches it will find its EXEC refused.
    pub(super) fn touch(&mut self, key: &[u8]) {
        if let Some(clients) = self.clients_of.get(key) {
            self.broken.extend(clients);
        }
    }

    /// Called before every key is removed at once (FLUSHALL): only keys that exist count
    /// as written, as in real Redis.
    pub(super) fn touch_all(&mut self, exists: impl Fn(&[u8]) -> bool) {
        for (key, clients) in &self.clients_of {
            if exists(key) {
                self.broken.extend(clients);
            }
        }
    }

    pub(super) fn keys_of(&self, client: ClientId) -> Vec<Vec<u8>> {
        self.keys_of
            .get(&client)
            .map(|keys| keys.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub(super) fn is_broken(&self, client: ClientId) -> bool {
        self.broken.contains(&client)
    }

    /// Forgets every key `client` watches.
    pub(super) fn unwatch(&mut self, client: ClientId) {
        self.broken.remove(&client);
        for key in self.keys_of.remove(&client).unwrap_or_default() {
            if let Some(clients) = self.clients_of.get_mut(&key) {
                clients.remove(&client);
                // An empty set would make every later write to the key look it up for nothing.
                if clients.is_empty() {
                    self.clients_of.remove(&key);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_touch_breaks_only_the_clients_watching_that_key() {
        let mut watchers = Watchers::default();
        let (a, b, c) = (
            watchers.new_client(),
            watchers.new_client(),
            watchers.new_client(),
        );
        watchers.watch(a, b"k".to_vec());
        watchers.watch(b, b"k".to_vec());
        watchers.watch(c, b"other".to_vec());
        watchers.touch(b"k");
        assert!(watchers.is_broken(a));
        assert!(watchers.is_broken(b));
        assert!(!watchers.is_broken(c));
    }

    #[test]
    fn unwatch_forgets_the_client_both_ways() {
        let mut watchers = Watchers::default();
        let (a, b) = (watchers.new_client(), watchers.new_client());
        watchers.watch(a, b"k".to_vec());
        watchers.watch(b, b"k".to_vec());
        watchers.touch(b"k");
        watchers.unwatch(a);
        assert!(!watchers.is_broken(a));
        assert!(watchers.keys_of(a).is_empty());

        // `a` no longer watches `k`: a later write breaks only `b`.
        watchers.unwatch(b);
        watchers.watch(b, b"k".to_vec());
        watchers.touch(b"k");
        assert!(!watchers.is_broken(a));
        assert!(watchers.is_broken(b));

        watchers.unwatch(b);
        assert!(watchers.clients_of.is_empty());
        assert!(watchers.keys_of.is_empty());
    }

    #[test]
    fn touch_all_breaks_only_watchers_of_existing_keys() {
        let mut watchers = Watchers::default();
        let (a, b) = (watchers.new_client(), watchers.new_client());
        watchers.watch(a, b"there".to_vec());
        watchers.watch(b, b"missing".to_vec());
        watchers.touch_all(|key| key == b"there");
        assert!(watchers.is_broken(a));
        assert!(!watchers.is_broken(b));
    }
}
