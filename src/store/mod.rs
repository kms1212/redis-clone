mod deadline;
mod waiters;
mod watchers;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    time::Instant,
};

pub(crate) use deadline::{Deadline, TimeUnit};
use waiters::Waiters;
pub(crate) use waiters::{Responder, Wait};
pub(crate) use watchers::ClientId;
use watchers::Watchers;

use crate::value::{Collection, End, Hash, List, Value, WrongType};

/// What an update to a collection returns: its result, and whether it changed the
/// collection. A command that only might change it (HDEL of a field that is not there, say)
/// has to say which happened.
pub(crate) enum Update<R> {
    Changed(R),
    Unchanged(R),
}

impl<R> Update<R> {
    pub(crate) fn changed_if(changed: bool, result: R) -> Self {
        if changed {
            Self::Changed(result)
        } else {
            Self::Unchanged(result)
        }
    }

    /// The result, and whether the collection changed.
    fn into_parts(self) -> (R, bool) {
        match self {
            Self::Changed(result) => (result, true),
            Self::Unchanged(result) => (result, false),
        }
    }
}

/// What is stored under one key.
struct Entry {
    value: Value,
    deadline: Option<Deadline>,
    /// Where the key sits in `Store::order`, the order SCAN walks.
    number: u64,
}

impl Entry {
    fn is_expired(&self, now: Instant) -> bool {
        self.deadline
            .is_some_and(|deadline| deadline.is_passed(now))
    }
}

/// Every key, its value, and when it expires.
///
/// Commands reach the data only through these methods, never through the collections
/// themselves, so rules about keys live here rather than in every command.
///
/// A key whose deadline has passed is treated as missing by every method that takes `now`,
/// and is removed on the spot (lazy expiry).
///
/// Every write that changes a key breaks the watch of the clients watching it (WATCH), so
/// their EXEC is refused. A removal is a write too, an expired key's included. A write
/// that changes nothing (DEL of a missing key, HDEL of a missing field) is not.
#[derive(Default)]
pub(crate) struct Store {
    entries: HashMap<Vec<u8>, Entry>,
    /// Keys that have a deadline, earliest first, so expired keys can be found without
    /// looking at the others. Holds `(d, k)` exactly when `entries[k].deadline == Some(d)`.
    /// Both fields are private, so only the methods below can break this, and each keeps it.
    deadlines: BTreeSet<(Deadline, Vec<u8>)>,
    /// Clients kept waiting for a list (BLPOP / BRPOP). They live here, next to the data,
    /// because the place that creates a list is the place that must notice them.
    waiters: Waiters,
    /// Keys that got a list while someone waited on them, oldest first, not yet served.
    /// `update_list` adds to it, so no command that creates a list can forget to.
    ready_keys: VecDeque<Vec<u8>>,
    /// Who watches which keys. Here for the same reason as `waiters`: every write passes
    /// through this type.
    watchers: Watchers,
    /// Every key under the number it got when it was stored, so SCAN can resume from a
    /// number. Holds `(n, k)` exactly when `entries[k].number == n`, like `deadlines`.
    order: BTreeMap<u64, Vec<u8>>,
    /// The number the next stored key gets. Never reused, so a key stored after a SCAN
    /// passed a number lands after it. Starts at 1: cursor 0 is the start of a scan.
    next_number: u64,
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
        self.watchers.touch(&key);
        self.insert_entry(key, value, deadline);
    }

    /// Replaces the value of a live key but keeps its deadline, unlike `set`. A missing or
    /// expired key is created without a deadline. This is how INCRBY writes its result.
    pub(crate) fn set_keeping_deadline(&mut self, key: Vec<u8>, value: Value, now: Instant) {
        self.watchers.touch(&key);
        // `contains` also removes an expired key, so its old deadline cannot carry over.
        if self.contains(&key, now) {
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.value = value;
            }
        } else {
            self.insert_entry(key, value, None);
        }
    }

    /// Runs `update` on the list under `key` and returns what it returns. This is the only
    /// way to change a list. It follows the rules of `update_collection`, plus one: a list
    /// created for a key that clients wait on (BLPOP) is recorded as ready, and they are
    /// served once the command is done (`take_ready_key`).
    ///
    /// A list that already exists has nobody waiting on it: a client that came while it held
    /// elements took one instead of waiting, and a list's arrival serves the waiters until
    /// either they or the elements run out.
    pub(crate) fn update_list<R>(
        &mut self,
        key: Vec<u8>,
        now: Instant,
        update: impl FnOnce(&mut List) -> Update<R>,
    ) -> Result<R, WrongType> {
        // A copy, made only when someone waits: `update_collection` takes the key itself.
        let ready_key =
            (self.waiters.is_waited_on(&key) && !self.contains(&key, now)).then(|| key.clone());
        let result = self.update_collection(key, now, update)?;
        if let Some(key) = ready_key
            && self.contains(&key, now)
        {
            self.ready_keys.push_back(key);
        }
        Ok(result)
    }

    /// Runs `update` on the hash under `key` and returns what it returns. This is the only
    /// way to change a hash. It follows the rules of `update_collection`.
    pub(crate) fn update_hash<R>(
        &mut self,
        key: Vec<u8>,
        now: Instant,
        update: impl FnOnce(&mut Hash) -> Update<R>,
    ) -> Result<R, WrongType> {
        self.update_collection(key, now, update)
    }

    /// Runs `update` on the collection (list, hash) under `key` and returns what it returns.
    /// Private, so a list cannot be changed here and skip what `update_list` adds.
    ///
    /// Every change to a collection goes through here, so these rules hold for every command:
    /// - a missing or expired key starts as an empty collection, without a deadline;
    /// - a collection left empty is removed. An empty one never stays in the store.
    ///
    /// A live collection keeps its deadline. If the key holds another type, `update` does
    /// not run.
    ///
    /// `update` is a closure: the caller passes in the code to run on the collection.
    /// `FnOnce` means it is called at most once, so it may move values (the elements to push)
    /// out of its surroundings. `R` is the result inside the `Update` the closure returns,
    /// chosen by each caller.
    /// `C` is the collection type, which the caller picks by the closure's argument type.
    fn update_collection<C: Collection, R>(
        &mut self,
        key: Vec<u8>,
        now: Instant,
        update: impl FnOnce(&mut C) -> Update<R>,
    ) -> Result<R, WrongType> {
        let Some(entry) = self.live_entry(&key, now) else {
            let mut collection = C::default();
            let (result, changed) = update(&mut collection).into_parts();
            if changed {
                self.watchers.touch(&key);
            }
            if !collection.is_empty() {
                self.insert_entry(key, collection.into_value(), None);
            }
            return Ok(result);
        };
        let collection = C::from_value_mut(&mut entry.value)?;
        let (result, changed) = update(collection).into_parts();
        // `collection` borrows from `self`; it is last used here, so `self` is free below.
        if collection.is_empty() {
            self.remove_entry(&key);
        }
        if changed {
            self.watchers.touch(&key);
        }
        Ok(result)
    }

    /// Keeps a client waiting until one of `wait.keys` gets a list, its deadline passes, or
    /// it disconnects. Its reply goes to `respond`.
    pub(crate) fn wait(&mut self, wait: Wait, respond: Responder) {
        self.waiters.add(wait, respond);
    }

    /// The oldest key that got a list while clients waited on it, if any is left to serve.
    pub(crate) fn take_ready_key(&mut self) -> Option<Vec<u8>> {
        self.ready_keys.pop_front()
    }

    /// The end of the list that the longest-waiting client on `key` takes from.
    pub(crate) fn next_waiter_end(&self, key: &[u8]) -> Option<End> {
        self.waiters.next_end(key)
    }

    /// Takes the longest-waiting client on `key`. It stops waiting on every key it gave.
    pub(crate) fn take_next_waiter(&mut self, key: &[u8]) -> Option<Responder> {
        self.waiters.take_next(key)
    }

    /// Takes every waiting client whose deadline has passed.
    pub(crate) fn take_timed_out_waiters(&mut self, now: Instant) -> Vec<Responder> {
        self.waiters.take_timed_out(now)
    }

    /// When the earliest waiting client times out, if any has a deadline.
    pub(crate) fn next_waiter_deadline(&self) -> Option<Deadline> {
        self.waiters.next_deadline()
    }

    /// Forgets waiting clients that disconnected.
    pub(crate) fn remove_departed_waiters(&mut self) {
        self.waiters.remove_departed();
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
        // Every case writes, except making a key without a deadline permanent (PERSIST).
        if previous.is_some() || deadline.is_some() {
            self.watchers.touch(key);
        }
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

    /// Gives a new connection the id it watches keys under.
    pub(crate) fn new_client(&mut self) -> ClientId {
        self.watchers.new_client()
    }

    /// Makes `client`'s EXEC fail if any of `keys` is written before it.
    pub(crate) fn watch(&mut self, client: ClientId, keys: Vec<Vec<u8>>, now: Instant) {
        for key in keys {
            // Removes the key first if it has expired. Watching it after that is like
            // watching a missing key, so the removal must not count against this watch.
            self.contains(&key, now);
            self.watchers.watch(client, key);
        }
    }

    /// Whether a key `client` watches was written since it started watching.
    pub(crate) fn watch_broken(&mut self, client: ClientId, now: Instant) -> bool {
        // A key that expired while watched breaks the watch too, as in real Redis, even if
        // nothing has removed it yet. Looking it up removes it, and the removal is a write.
        // A copy of the keys: looking them up needs `self` mutably.
        for key in self.watchers.keys_of(client) {
            self.contains(&key, now);
        }
        self.watchers.is_broken(client)
    }

    /// Forgets every key `client` watches.
    pub(crate) fn unwatch(&mut self, client: ClientId) {
        self.watchers.unwatch(client);
    }

    /// Returns whether the key was there. An expired key was not.
    pub(crate) fn remove(&mut self, key: &[u8], now: Instant) -> bool {
        self.contains(key, now) && self.remove_entry(key).is_some()
    }

    /// Every key that has not expired, in no particular order. Expired keys are skipped but
    /// not removed, so this only reads.
    pub(crate) fn keys(&self, now: Instant) -> impl Iterator<Item = &[u8]> {
        self.entries
            .iter()
            .filter(move |(_, entry)| !entry.is_expired(now))
            .map(|(key, _)| key.as_slice())
    }

    /// Looks at up to `count` keys, starting at `cursor`, and returns the cursor to continue
    /// from (0 once every key has been looked at) and those of them that have not expired.
    /// Expired ones are removed on the way, as in real Redis.
    ///
    /// A key that exists for the whole scan is returned at least once: its number does not
    /// change, and the cursor only moves forward. A key stored again during the scan gets a
    /// new, larger number, so it may come twice, which real Redis allows too.
    pub(crate) fn scan(&mut self, cursor: u64, count: usize, now: Instant) -> (u64, Vec<Vec<u8>>) {
        // `count` plus one: the one past the end is where the next call starts.
        let mut batch: Vec<(u64, Vec<u8>)> = self
            .order
            .range(cursor..)
            .take(count.saturating_add(1))
            .map(|(&number, key)| (number, key.clone()))
            .collect();
        let next = if batch.len() > count {
            batch.pop().map_or(0, |(number, _)| number)
        } else {
            0
        };
        // Copies, because checking a key for expiry needs `self` mutably.
        let keys = batch
            .into_iter()
            .map(|(_, key)| key)
            .filter(|key| self.contains(key, now))
            .collect();
        (next, keys)
    }

    /// Number of keys, counting expired ones not removed yet. Real Redis counts them too.
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn clear(&mut self) {
        let entries = &self.entries;
        self.watchers.touch_all(|key| entries.contains_key(key));
        self.entries.clear();
        self.deadlines.clear();
        self.order.clear();
    }

    /// Removes every key whose deadline has passed (active expiry). Looks only at the front
    /// of the index, so keys without a deadline, or with a later one, cost nothing.
    pub(crate) fn remove_expired(&mut self, now: Instant) {
        while self
            .deadlines
            .first()
            .is_some_and(|(deadline, _)| deadline.is_passed(now))
        {
            if let Some((_, key)) = self.deadlines.pop_first()
                && let Some(entry) = self.entries.remove(&key)
            {
                self.order.remove(&entry.number);
                self.watchers.touch(&key);
            }
        }
    }

    /// The entry under `key`, unless it is missing or expired. An expired one is removed.
    fn live_entry(&mut self, key: &[u8], now: Instant) -> Option<&mut Entry> {
        if self.entries.get(key)?.is_expired(now) {
            self.remove_entry(key);
            return None;
        }
        self.entries.get_mut(key)
    }

    /// Removes the key from both collections, whether or not it has expired.
    fn remove_entry(&mut self, key: &[u8]) -> Option<Entry> {
        // remove_entry hands back the stored key, so the index lookup needs no new copy.
        let (key, entry) = self.entries.remove_entry(key)?;
        self.watchers.touch(&key);
        self.order.remove(&entry.number);
        if let Some(deadline) = entry.deadline {
            self.deadlines.remove(&(deadline, key));
        }
        Some(entry)
    }

    /// Stores a key that is not in `entries`, and lists it in every index.
    fn insert_entry(&mut self, key: Vec<u8>, value: Value, deadline: Option<Deadline>) {
        self.next_number += 1;
        let number = self.next_number;
        // Each index needs a copy of its own: each collection owns the keys it holds.
        self.order.insert(number, key.clone());
        if let Some(deadline) = deadline {
            self.deadlines.insert((deadline, key.clone()));
        }
        let entry = Entry {
            value,
            deadline,
            number,
        };
        self.entries.insert(key, entry);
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
            store.update_list(b"k".to_vec(), now, |list| Update::Unchanged(list.len())),
            Ok(0)
        );
        assert!(!store.contains(b"k", now));

        let len = store.update_list(b"k".to_vec(), now, |list| {
            list.push(End::Right, b"a".to_vec());
            Update::Changed(list.len())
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
            Update::Changed(list.len())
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
                list.push(End::Right, b"a".to_vec());
                Update::Changed(())
            })
            .unwrap();
        store.set_deadline(b"k", in_ten_seconds(now), now);

        let popped = store.update_list(b"k".to_vec(), now, |list| {
            Update::Changed(list.pop(End::Left))
        });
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
        let result = store.update_list(b"s".to_vec(), now, |_| {
            ran = true;
            Update::Unchanged(())
        });
        assert_eq!(result, Err(WrongType));
        assert!(!ran);
        assert_eq!(store.get(b"s", now), Some(&string(b"v")));
    }

    #[test]
    fn the_scan_order_lists_exactly_the_stored_keys() {
        let now = Instant::now();
        let mut store = Store::default();
        let in_order = |store: &Store| {
            let mut listed: Vec<&[u8]> = store.order.values().map(Vec::as_slice).collect();
            listed.sort();
            let mut stored: Vec<&[u8]> = store.entries.keys().map(Vec::as_slice).collect();
            stored.sort();
            listed == stored
                && store
                    .order
                    .iter()
                    .all(|(number, key)| store.entries[key].number == *number)
        };
        store.set(b"a".to_vec(), string(b"1"), in_ten_seconds(now));
        store.set(b"b".to_vec(), string(b"1"), None);
        store.set(b"b".to_vec(), string(b"2"), None);
        store.set_keeping_deadline(b"c".to_vec(), string(b"1"), now);
        store
            .update_list(b"d".to_vec(), now, |list| {
                list.push(End::Right, b"x".to_vec());
                Update::Changed(())
            })
            .unwrap();
        assert!(in_order(&store));
        assert_eq!(store.order.len(), 4);

        store.remove(b"c", now);
        store
            .update_list(b"d".to_vec(), now, |list| {
                Update::Changed(list.pop(End::Left))
            })
            .unwrap();
        store.remove_expired(now + Duration::from_secs(10));
        assert!(in_order(&store));
        assert_eq!(store.order.len(), 1);

        store.clear();
        assert!(store.order.is_empty());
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
