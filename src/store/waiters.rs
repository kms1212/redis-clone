use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    time::Instant,
};

use super::Deadline;

use tokio::sync::oneshot;

use crate::{
    reply::Reply,
    value::{End, List},
};

/// A client asking to be kept waiting until one of `keys` holds a list (BLPOP / BRPOP).
pub(crate) struct Wait {
    /// In the order the client gave them.
    pub(crate) keys: Vec<Vec<u8>>,
    /// Which end of the list the client takes from.
    pub(crate) end: End,
    /// When to give up and reply with a null array. `None` waits forever.
    pub(crate) deadline: Option<Deadline>,
}

/// A waiting client: what it waits for, and where its reply goes.
struct Waiter {
    wait: Wait,
    respond: oneshot::Sender<Reply>,
}

/// Every waiting client. A waiter is listed in three places, so each question is cheap:
/// who waits on this key (`queues`), whose time is up (`deadlines`), and the waiter itself
/// (`waiters`). `remove` is the only way out, and it clears all three, so a waiter is in
/// `queues` and `deadlines` exactly while it is in `waiters`.
#[derive(Default)]
pub(super) struct Waiters {
    /// Never reused, so a stale id cannot point at a newer waiter.
    next_id: u64,
    waiters: HashMap<u64, Waiter>,
    /// Per key, the waiters in the order they arrived: the front one is served first.
    queues: HashMap<Vec<u8>, VecDeque<u64>>,
    /// Waiters that have a deadline, earliest first (the same idea as `Store::deadlines`).
    deadlines: BTreeSet<(Deadline, u64)>,
}

impl Waiters {
    pub(super) fn add(&mut self, wait: Wait, respond: oneshot::Sender<Reply>) {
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

    /// Hands elements of `list`, the list now under `key`, to the clients waiting on it,
    /// earliest first, one element each, until the list or the waiters run out.
    pub(super) fn serve(&mut self, key: &[u8], list: &mut List) {
        while !list.is_empty() {
            let Some(&id) = self.queues.get(key).and_then(VecDeque::front) else {
                return;
            };
            let Some(Waiter { wait, respond }) = self.remove(id) else {
                return;
            };
            let Some(element) = list.pop(wait.end) else {
                return;
            };
            let reply = Reply::Array(vec![Reply::Bulk(key.to_vec()), Reply::Bulk(element)]);
            // `send` fails when the client is gone (it disconnected while waiting) and hands
            // the reply back. The element goes back where it came from, for the next waiter.
            if let Err(Reply::Array(mut pair)) = respond.send(reply)
                && let Some(Reply::Bulk(element)) = pair.pop()
            {
                list.push(wait.end, element);
            }
        }
    }

    /// Replies with a null array to every waiter whose deadline has passed.
    pub(super) fn time_out(&mut self, now: Instant) {
        while let Some(&(deadline, id)) = self.deadlines.first()
            && deadline.is_passed(now)
        {
            if let Some(waiter) = self.remove(id) {
                // Fails only if the client is gone too; then there is nobody to tell.
                let _ = waiter.respond.send(Reply::NullArray);
            }
        }
    }

    /// The earliest deadline of any waiter, so the store's owner knows when to wake up.
    pub(super) fn next_deadline(&self) -> Option<Deadline> {
        self.deadlines.first().map(|&(deadline, _)| deadline)
    }

    /// Forgets waiters whose clients disconnected. Without this, a client gone while
    /// waiting forever on a key nobody pushes to would stay in memory forever.
    pub(super) fn remove_departed(&mut self) {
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
