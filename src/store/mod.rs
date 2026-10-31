use std::collections::HashMap;

/// Every key and its value. Bytes, not String: Redis strings are binary safe.
///
/// Commands reach the data only through these methods, never through the map itself, so
/// rules about keys live here rather than in every command.
#[derive(Default)]
pub(crate) struct Store {
    entries: HashMap<Vec<u8>, Vec<u8>>,
}

impl Store {
    pub(crate) fn get(&self, key: &[u8]) -> Option<&[u8]> {
        self.entries.get(key).map(Vec::as_slice)
    }

    pub(crate) fn contains(&self, key: &[u8]) -> bool {
        self.entries.contains_key(key)
    }

    /// Replaces whatever was stored under `key`.
    pub(crate) fn set(&mut self, key: Vec<u8>, value: Vec<u8>) {
        self.entries.insert(key, value);
    }

    /// Returns whether the key was there.
    pub(crate) fn remove(&mut self, key: &[u8]) -> bool {
        self.entries.remove(key).is_some()
    }
}
