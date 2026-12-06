use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    time::Instant,
};

use super::Deadline;

use tokio::sync::oneshot;

use crate::{reply::Reply, value::End};

/// A client asking to be kept waiting until one of `keys` holds a list (BLPOP / BRPOP).
pub(crate) struct Wait {
    /// In the order the client gave them.
    pub(crate) keys: Vec<Vec<u8>>,
    /// Which end of the list the client takes from.
    pub(crate) end: End,
    /// When to give up. `None` waits forever.
    pub(crate) deadline: Option<Deadline>,
}

/// Where a waiting client's reply goes. The store only keeps it: what to send is up to
/// the blocking commands (`command::blpop`).
pub(crate) type Responder = oneshot::Sender<Reply>;

/// A waiting client: what it waits for, and where its reply goes.
struct Waiter {
    wait: Wait,
    respond: Responder,
}

/// Every waiting client. A waiter is listed in three places, so each question is cheap:
/// who waits on this key (`queues`), whose time is up (`deadlines`), and the waiter itself
/// (`waiters`). `remove` is the only way out, and it clears all three, so a waiter is in
/// `queues` and `deadlines` exactly while it is in `waiters`.
#[derive(Default)]
pub(crate) struct Waiters {
    /// Never reused, so a stale id cannot point at a newer waiter.
    next_id: u64,
    waiters: HashMap<u64, Waiter>,
    /// Per key, the waiters in the order they arrived: the front one is served first.
    queues: HashMap<Vec<u8>, VecDeque<u64>>,
    /// Waiters that have a deadline, earliest first (the same idea as `Keyspace::deadlines`).
    deadlines: BTreeSet<(Deadline, u64)>,
}

impl Waiters {
    pub(crate) fn add(&mut self, wait: Wait, respond: Responder) {
        let id = self.next_id;
        self.next_id += 1;
        for key in &wait.keys {
            // Each key in `queues` is a copy: the map owns its keys, and so does `wait`.
            self.queues.entry(key.clone()).or_default().push_back(id);
        }
        if let Some(deadline) = wait.deadline {
            self.deadlines.insert((deadline, id));
        }
        self.waiters.insert(id, Waiter { wait, respond });
    }

    pub(super) fn is_waited_on(&self, key: &[u8]) -> bool {
        self.queues.contains_key(key)
    }

    /// The end of the list that the longest-waiting client on `key` takes from.
    pub(crate) fn next_end(&self, key: &[u8]) -> Option<End> {
        let id = self.queues.get(key)?.front()?;
        self.waiters.get(id).map(|waiter| waiter.wait.end)
    }

    /// Takes the longest-waiting client on `key`. It stops waiting on every key it gave.
    pub(crate) fn take_next(&mut self, key: &[u8]) -> Option<Responder> {
        let &id = self.queues.get(key)?.front()?;
        self.remove(id).map(|waiter| waiter.respond)
    }

    /// Takes every client whose deadline has passed.
    pub(crate) fn take_timed_out(&mut self, now: Instant) -> Vec<Responder> {
        let mut timed_out = Vec::new();
        while let Some(&(deadline, id)) = self.deadlines.first()
            && deadline.is_passed(now)
        {
            if let Some(waiter) = self.remove(id) {
                timed_out.push(waiter.respond);
            }
        }
        timed_out
    }

    /// The earliest deadline of any waiter, so the store's owner knows when to wake up.
    pub(crate) fn next_deadline(&self) -> Option<Deadline> {
        self.deadlines.first().map(|&(deadline, _)| deadline)
    }

    /// Forgets waiters whose clients disconnected. Without this, a client gone while
    /// waiting forever on a key nobody pushes to would stay in memory forever.
    pub(crate) fn remove_departed(&mut self) {
        let departed: Vec<u64> = self
            .waiters
            .iter()
            .filter(|(_, waiter)| waiter.respond.is_closed())
            .map(|(&id, _)| id)
            .collect();
        for id in departed {
            self.remove(id);
        }
    }

    fn remove(&mut self, id: u64) -> Option<Waiter> {
        let waiter = self.waiters.remove(&id)?;
        for key in &waiter.wait.keys {
            if let Some(queue) = self.queues.get_mut(key) {
                queue.retain(|&queued| queued != id);
                // Like an empty list, an empty queue does not stay around.
                if queue.is_empty() {
                    self.queues.remove(key);
                }
            }
        }
        if let Some(deadline) = waiter.wait.deadline {
            self.deadlines.remove(&(deadline, id));
        }
        Some(waiter)
    }
}
