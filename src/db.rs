use std::time::{Duration, Instant};

use tokio::{
    select,
    sync::{mpsc, oneshot},
    time::{MissedTickBehavior, interval, sleep_until},
};

use crate::{
    command::{Command, Outcome, time_out_waiters},
    error::Error,
    reply::Reply,
    store::{Deadline, Store},
};

/// How many requests may wait for the store before senders have to wait too. Each connection
/// has at most one request in flight, so this only matters with many connections at once.
const QUEUE_LEN: usize = 256;

/// How often expired keys are removed. Real Redis runs its cycle 10 times a second (`hz 10`).
const EXPIRY_PERIOD: Duration = Duration::from_millis(100);

/// The keyspace shared by every connection. The store itself belongs to a single task (an
/// "actor") that runs commands one at a time; `Db` is only a handle that sends it commands.
/// Real Redis is built the same way: one thread executes every command.
///
/// Cloning is cheap: it copies the sending end of a channel, not the store.
///
/// Why a task rather than `Arc<Mutex<Store>>`: a blocking command (BLPOP) leaves a client
/// waiting inside the store until some later command serves it. With one owner, "run the
/// command" and "serve whoever waits" happen in one place, with nothing else in between.
///
/// Revisit this when, with a multi-threaded runtime, throughput stops growing as connections
/// are added: every command goes through this one task, so it is the bottleneck. Real Redis
/// moves reading and writing sockets to other threads but keeps execution on one.
#[derive(Clone)]
pub(crate) struct Db {
    requests: mpsc::Sender<Request>,
}

/// One command on its way to the store, and where its reply goes back.
struct Request {
    command: Command,
    respond: oneshot::Sender<Reply>,
}

impl Db {
    /// Spawns the task that owns an empty store, so it needs a running tokio runtime.
    pub(crate) fn start() -> Self {
        let (requests, receiver) = mpsc::channel(QUEUE_LEN);
        tokio::spawn(run(receiver));
        Self { requests }
    }

    /// Runs `command` against the store and waits for its reply.
    pub(crate) async fn execute(&self, command: Command) -> Result<Reply, Error> {
        let (respond, reply) = oneshot::channel();
        self.requests
            .send(Request { command, respond })
            .await
            .map_err(|_| Error::DbStopped)?;
        reply.await.map_err(|_| Error::DbStopped)
    }
}

/// Owns the store until every `Db` handle is dropped. Nothing else ever touches it.
async fn run(mut requests: mpsc::Receiver<Request>) {
    let mut store = Store::default();
    let mut expiry = interval(EXPIRY_PERIOD);
    // If a cycle runs late, just wait a full period again instead of firing a burst to catch up.
    expiry.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let next_timeout = store.next_waiter_deadline();
        // Waits for whichever comes first: the next command, the next expiry cycle, or a
        // waiting client's timeout.
        select! {
            request = requests.recv() => {
                // `None`: every handle is gone, so no command can ever arrive again.
                let Some(Request { command, respond }) = request else {
                    return;
                };
                match command.execute(&mut store, Instant::now()) {
                    // Fails only if the connection is already gone; nobody is left to tell.
                    Outcome::Reply(reply) => {
                        let _ = respond.send(reply);
                    }
                    // The reply channel goes to the store, which answers later.
                    Outcome::Wait(wait) => store.wait(wait, respond),
                }
            }
            _ = expiry.tick() => {
                // Removes expired keys that nobody reads, which lazy expiry alone would keep
                // in memory forever.
                store.remove_expired(Instant::now());
                store.remove_departed_waiters();
            }
            // `if` turns this branch off while nobody waits with a timeout. Without a
            // deadline there is nothing to sleep until, hence the placeholder `now`.
            _ = sleep_until(next_timeout.map_or_else(Instant::now, Deadline::instant).into()), if next_timeout.is_some() => {
                time_out_waiters(&mut store, Instant::now());
            }
        }
    }
}
