mod deadline;

use std::{
    collections::{BTreeSet, HashMap},
    time::Instant,
};

pub(crate) use deadline::{Deadline, TimeUnit};

use crate::value::{List, Value, WrongType};

/// What is stored under one key.
struct Entry {
    value: Value,
    deadline: Option<Deadline>,
}

/// Every key, its value, and when it expires.
///
/// Commands reach the data only through these methods, never through the collections
/// themselves, so rules about keys live here rather than in every command.
///
/// A key whose deadline has passed is treated as missing by every method that takes `now`,
/// and is removed on the spot (lazy expiry).
#[derive(Default)]
pub(crate) struct Store {
    entries: HashMap<Vec<u8>, Entry>,
    /// Keys that have a deadline, earliest first, so expired keys can be found without
    /// looking at the others. Holds `(d, k)` exactly when `entries[k].deadline == Some(d)`.
    /// Both fields are private, so only the methods below can break this, and each keeps it.
    deadlines: BTreeSet<(Deadline, Vec<u8>)>,
}

impl Store {
    pub(crate) fn get(&mut self, key: &[u8], now: Instant) -> Option<&Value> {
        self.live_entry(key, now).map(|entry| &entry.value)
    }

    pub(crate) fn contains(&mut self, key: &[u8], now: Instant) -> bool {
        self.live_entry(key, now).is_some()
    }

    /// `None` if the key is missing; otherwise its deadline, `None` meaning it never expires.
    pub(crate) fn deadline(&mut self, key: &[u8], now: Instant) -> Option<Option<Deadline>> {
        self.live_entry(key, now).map(|entry| entry.deadline)
    }

    /// Replaces whatever was stored under `key`, including its old deadline.
    pub(crate) fn set(&mut self, key: Vec<u8>, value: Value, deadline: Option<Deadline>) {
        self.remove_entry(&key);
        if let Some(deadline) = deadline {
            // The index needs a copy of its own: each collection owns the keys it holds.
            self.deadlines.insert((deadline, key.clone()));
        }
        self.entries.insert(key, Entry { value, deadline });
    }

    /// Replaces the value of a live key but keeps its deadline, unlike `set`. A missing or
    /// expired key is created without a deadline. This is how INCRBY writes its result.
    pub(crate) fn set_keeping_deadline(&mut self, key: Vec<u8>, value: Value, now: Instant) {
        // `contains` also removes an expired key, so its old deadline cannot carry over.
        if self.contains(&key, now) {
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.value = value;
            }
        } else {
            self.entries.insert(
                key,
                Entry {
                    value,
                    deadline: None,
                },
            );
        }
    }

    /// Runs `update` on the list under `key` and returns what it returns. This is the only
    /// way to change a list, so two rules about list keys hold for every command:
    /// - a missing or expired key starts as an empty list, without a deadline;
    /// - a list left empty is removed. An empty list never stays in the store.
    ///
    /// A live list keeps its deadline. If the key holds another type, `update` does not run.
    ///
    /// `update` is a closure: the caller passes in the code to run on the list. `FnOnce`
    /// means it is called at most once, so it may move values (the elements to push) out of
    /// its surroundings. `R` is whatever that closure returns, chosen by each caller.
    pub(crate) fn update_list<R>(
        &mut self,
        key: Vec<u8>,
        now: Instant,
        update: impl FnOnce(&mut List) -> R,
    ) -> Result<R, WrongType> {
        let Some(entry) = self.live_entry(&key, now) else {
            let mut list = List::default();
            let result = update(&mut list);
            if !list.is_empty() {
                let entry = Entry {
                    value: Value::List(list),
                    deadline: None,
                };
                self.entries.insert(key, entry);
            }
            return Ok(result);
        };
        let list = entry.value.as_list_mut()?;
        let result = update(list);
        // `list` borrows from `self`; it is last used here, so `self` is free again below.
        if list.is_empty() {
            self.remove_entry(&key);
        }
        Ok(result)
    }

    /// Changes the deadline of an existing key (`None` makes it permanent). A deadline that
    /// has already passed removes the key at once. Returns the previous deadline, or `None`
    /// if the key is missing, in which case nothing happens.
    pub(crate) fn set_deadline(
        &mut self,
        key: &[u8],
        deadline: Option<Deadline>,
        now: Instant,
    ) -> Option<Option<Deadline>> {
        let previous = self.deadline(key, now)?;
        if deadline.is_some_and(|deadline| deadline.is_passed(now)) {
            self.remove_entry(key);
            return Some(previous);
        }
        // A BTreeSet lookup needs a whole `(Deadline, Vec<u8>)`, so the key is copied here
        // (and once more for the new entry, which the index keeps).
        if let Some(previous) = previous {
            self.deadlines.remove(&(previous, key.to_vec()));
        }
        if let Some(deadline) = deadline {
            self.deadlines.insert((deadline, key.to_vec()));
        }
        if let Some(entry) = self.entries.get_mut(key) {
            entry.deadline = deadline;
        }
        Some(previous)
    }

    /// Returns whether the key was there. An expired key was not.
    pub(crate) fn remove(&mut self, key: &[u8], now: Instant) -> bool {
        self.contains(key, now) && self.remove_entry(key).is_some()
    }

    /// Number of keys, counting expired ones not removed yet. Real Redis counts them too.
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.deadlines.clear();
    }

    /// Removes every key whose deadline has passed (active expiry). Looks only at the front
    /// of the index, so keys without a deadline, or with a later one, cost nothing.
    pub(crate) fn remove_expired(&mut self, now: Instant) {
        while self
            .deadlines
            .first()
            .is_some_and(|(deadline, _)| deadline.is_passed(now))
        {
            if let Some((_, key)) = self.deadlines.pop_first() {
                self.entries.remove(&key);
            }
        }
    }

    /// The entry under `key`, unless it is missing or expired. An expired one is removed.
    fn live_entry(&mut self, key: &[u8], now: Instant) -> Option<&mut Entry> {
        let expired = self
            .entries
            .get(key)?
            .deadline
            .is_some_and(|deadline| deadline.is_passed(now));
        if expired {
            self.remove_entry(key);
            return None;
        }
        self.entries.get_mut(key)
    }

    /// Removes the key from both collections, whether or not it has expired.
    fn remove_entry(&mut self, key: &[u8]) -> Option<Entry> {
        // remove_entry hands back the stored key, so the index lookup needs no new copy.
        let (key, entry) = self.entries.remove_entry(key)?;
        if let Some(deadline) = entry.deadline {
            self.deadlines.remove(&(deadline, key));
        }
        Some(entry)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::value::{End, Str};

    fn string(bytes: &[u8]) -> Value {
        Value::Str(Str::new(bytes.to_vec()))
    }

    fn in_ten_seconds(now: Instant) -> Option<Deadline> {
        Deadline::after(10, TimeUnit::Seconds, now)
    }

    #[test]
    fn key_is_missing_once_its_deadline_passes() {
        let now = Instant::now();
        let mut store = Store::default();
        store.set(b"k".to_vec(), string(b"v"), in_ten_seconds(now));

        let before = now + Duration::from_millis(9_999);
        assert_eq!(store.get(b"k", before), Some(&string(b"v")));

        let after = now + Duration::from_secs(10);
        assert_eq!(store.get(b"k", after), None);
        assert!(!store.contains(b"k", after));
        assert!(!store.remove(b"k", after));
        assert_eq!(store.deadline(b"k", after), None);
    }

    #[test]
    fn set_without_deadline_drops_the_old_one() {
        let now = Instant::now();
        let mut store = Store::default();
        store.set(b"k".to_vec(), string(b"v1"), in_ten_seconds(now));
        store.set(b"k".to_vec(), string(b"v2"), None);

        let later = now + Duration::from_secs(60);
        assert_eq!(store.get(b"k", later), Some(&string(b"v2")));
        assert_eq!(store.deadline(b"k", later), Some(None));
    }

    #[test]
    fn set_deadline_returns_the_previous_one() {
        let now = Instant::now();
        let mut store = Store::default();
        assert_eq!(store.set_deadline(b"k", in_ten_seconds(now), now), None);

        store.set(b"k".to_vec(), string(b"v"), None);
        assert_eq!(
            store.set_deadline(b"k", in_ten_seconds(now), now),
            Some(None)
        );
        assert_eq!(
            store.set_deadline(b"k", None, now),
            Some(in_ten_seconds(now))
        );
        assert_eq!(
            store.deadline(b"k", now + Duration::from_secs(60)),
            Some(None)
        );
    }

    #[test]
    fn remove_expired_removes_only_keys_whose_deadline_passed() {
        let now = Instant::now();
        let mut store = Store::default();
        store.set(b"soon".to_vec(), string(b"v"), in_ten_seconds(now));
        store.set(b"never".to_vec(), string(b"v"), None);
        store.set(
            b"later".to_vec(),
            string(b"v"),
            Deadline::after(60, TimeUnit::Seconds, now),
        );
        // Its old deadline must leave the index too, or the cycle would delete the new value.
        store.set(b"overwritten".to_vec(), string(b"v"), in_ten_seconds(now));
        store.set(b"overwritten".to_vec(), string(b"v2"), None);

        store.remove_expired(now + Duration::from_secs(10));

        assert_eq!(store.len(), 3);
        let later = now + Duration::from_secs(10);
        assert!(!store.contains(b"soon", later));
        assert!(store.contains(b"overwritten", later));
    }

    #[test]
    fn set_keeping_deadline_keeps_a_live_deadline_only() {
        let now = Instant::now();
        let mut store = Store::default();
        store.set(b"live".to_vec(), string(b"1"), in_ten_seconds(now));
        store.set_keeping_deadline(b"live".to_vec(), string(b"2"), now);
        assert_eq!(store.get(b"live", now), Some(&string(b"2")));
        assert_eq!(store.deadline(b"live", now), Some(in_ten_seconds(now)));

        let later = now + Duration::from_secs(10);
        store.set_keeping_deadline(b"live".to_vec(), string(b"3"), later);
        assert_eq!(store.deadline(b"live", later), Some(None));
        // The expired deadline left the index too, so the cycle does not delete the new value.
        store.remove_expired(later);
        assert_eq!(store.get(b"live", later), Some(&string(b"3")));

        store.set_keeping_deadline(b"new".to_vec(), string(b"1"), now);
        assert_eq!(store.deadline(b"new", now), Some(None));
    }

    #[test]
    fn update_list_creates_a_missing_key_only_if_the_list_ends_up_with_elements() {
        let now = Instant::now();
        let mut store = Store::default();
        assert_eq!(
            store.update_list(b"k".to_vec(), now, |list| list.len()),
            Ok(0)
        );
        assert!(!store.contains(b"k", now));

        let len = store.update_list(b"k".to_vec(), now, |list| {
            list.push(End::Right, b"a".to_vec());
            list.len()
        });
        assert_eq!(len, Ok(1));
        assert_eq!(store.deadline(b"k", now), Some(None));
    }

    #[test]
    fn update_list_keeps_a_live_deadline_and_restarts_an_expired_key() {
        let now = Instant::now();
        let mut store = Store::default();
        let push = |list: &mut List| {
            list.push(End::Right, b"a".to_vec());
            list.len()
        };
        assert_eq!(store.update_list(b"k".to_vec(), now, push), Ok(1));
        store.set_deadline(b"k", in_ten_seconds(now), now);
        assert_eq!(store.update_list(b"k".to_vec(), now, push), Ok(2));
        assert_eq!(store.deadline(b"k", now), Some(in_ten_seconds(now)));

        let later = now + Duration::from_secs(10);
        assert_eq!(store.update_list(b"k".to_vec(), later, push), Ok(1));
        assert_eq!(store.deadline(b"k", later), Some(None));
        // The expired deadline left the index too, so the cycle does not delete the new list.
        store.remove_expired(later);
        assert!(store.contains(b"k", later));
    }

    #[test]
    fn update_list_removes_a_list_left_empty_from_both_collections() {
        let now = Instant::now();
        let mut store = Store::default();
        store
            .update_list(b"k".to_vec(), now, |list| {
                list.push(End::Right, b"a".to_vec())
            })
            .unwrap();
        store.set_deadline(b"k", in_ten_seconds(now), now);

        let popped = store.update_list(b"k".to_vec(), now, |list| list.pop(End::Left));
        assert_eq!(popped, Ok(Some(b"a".to_vec())));
        assert_eq!(store.len(), 0);
        // The deadline left the index too: a key made again under the same name must not
        // be deleted by the expiry cycle when the old deadline passes.
        store.set(b"k".to_vec(), string(b"v"), None);
        store.remove_expired(now + Duration::from_secs(10));
        assert!(store.contains(b"k", now + Duration::from_secs(10)));
    }

    #[test]
    fn update_list_refuses_another_type_without_running_the_update() {
        let now = Instant::now();
        let mut store = Store::default();
        store.set(b"s".to_vec(), string(b"v"), None);
        let mut ran = false;
        let result = store.update_list(b"s".to_vec(), now, |_| ran = true);
        assert_eq!(result, Err(WrongType));
        assert!(!ran);
        assert_eq!(store.get(b"s", now), Some(&string(b"v")));
    }

    #[test]
    fn passed_deadline_removes_the_key_at_once() {
        let now = Instant::now();
        let mut store = Store::default();
        store.set(b"k".to_vec(), string(b"v"), None);
        let past = Deadline::after(0, TimeUnit::Seconds, now);
        assert_eq!(store.set_deadline(b"k", past, now), Some(None));
        assert!(!store.contains(b"k", now));
    }
}
