use std::time::{Duration, Instant};

use tokio::{
    select,
    sync::{mpsc, oneshot},
    time::{MissedTickBehavior, interval, sleep_until},
};

use crate::{
    command::{Command, Outcome, Queued, exec, time_out_waiters},
    error::Error,
    reply::Reply,
    store::{ClientId, Deadline, Store},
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

/// Something for the store to do, and where the answer goes back.
enum Request {
    /// A new connection asks for the id it will watch keys under.
    Connect(oneshot::Sender<ClientId>),
    Execute(Command, oneshot::Sender<Reply>),
    Watch(ClientId, Vec<Vec<u8>>, oneshot::Sender<()>),
    Exec(ClientId, Vec<Queued>, oneshot::Sender<Reply>),
    Unwatch(ClientId, oneshot::Sender<()>),
}

impl Db {
    /// Spawns the task that owns an empty store, so it needs a running tokio runtime.
    pub(crate) fn start() -> Self {
        let (requests, receiver) = mpsc::channel(QUEUE_LEN);
        tokio::spawn(run(receiver));
        Self { requests }
    }

    pub(crate) async fn connect(&self) -> Result<ClientId, Error> {
        self.ask(Request::Connect).await
    }

    /// Runs `command` against the store and waits for its reply.
    pub(crate) async fn execute(&self, command: Command) -> Result<Reply, Error> {
        self.ask(|respond| Request::Execute(command, respond)).await
    }

    pub(crate) async fn watch(&self, client: ClientId, keys: Vec<Vec<u8>>) -> Result<(), Error> {
        self.ask(|respond| Request::Watch(client, keys, respond))
            .await
    }

    /// Runs a transaction's commands; see `command::exec`.
    pub(crate) async fn exec(&self, client: ClientId, queued: Vec<Queued>) -> Result<Reply, Error> {
        self.ask(|respond| Request::Exec(client, queued, respond))
            .await
    }

    pub(crate) async fn unwatch(&self, client: ClientId) -> Result<(), Error> {
        self.ask(|respond| Request::Unwatch(client, respond)).await
    }

    /// Sends the request that `request` builds around a reply channel, and waits for the
    /// answer. `T` is the answer's type, which differs between requests.
    async fn ask<T>(
        &self,
        request: impl FnOnce(oneshot::Sender<T>) -> Request,
    ) -> Result<T, Error> {
        let (respond, answer) = oneshot::channel();
        self.requests
            .send(request(respond))
            .await
            .map_err(|_| Error::DbStopped)?;
        answer.await.map_err(|_| Error::DbStopped)
    }
}

/// Does what `request` asks. Sending the answer fails only if the connection is already
/// gone; then nobody is left to tell, so those failures are ignored.
fn handle(store: &mut Store, request: Request, now: Instant) {
    match request {
        Request::Connect(respond) => {
            let _ = respond.send(store.clients().watchers.new_client());
        }
        Request::Execute(command, respond) => match command.execute(store, now) {
            Outcome::Reply(reply) => {
                let _ = respond.send(reply);
            }
            // The reply channel goes to the store, which answers later.
            Outcome::Wait(wait) => store.clients().waiters.add(wait, respond),
        },
        Request::Watch(client, keys, respond) => {
            store.watch(client, keys, now);
            let _ = respond.send(());
        }
        Request::Exec(client, queued, respond) => {
            let _ = respond.send(exec(store, client, queued, now));
        }
        Request::Unwatch(client, respond) => {
            store.clients().watchers.unwatch(client);
            let _ = respond.send(());
        }
    }
}

/// Owns the store until every `Db` handle is dropped. Nothing else ever touches it.
async fn run(mut requests: mpsc::Receiver<Request>) {
    let mut store = Store::default();
    let mut expiry = interval(EXPIRY_PERIOD);
    // If a cycle runs late, just wait a full period again instead of firing a burst to catch up.
    expiry.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let next_timeout = store.clients().waiters.next_deadline();
        // Waits for whichever comes first: the next command, the next expiry cycle, or a
        // waiting client's timeout.
        select! {
            request = requests.recv() => {
                // `None`: every handle is gone, so no command can ever arrive again.
                let Some(request) = request else {
                    return;
                };
                handle(&mut store, request, Instant::now());
            }
            _ = expiry.tick() => {
                // Removes expired keys that nobody reads, which lazy expiry alone would keep
                // in memory forever.
                store.remove_expired(Instant::now());
                store.clients().waiters.remove_departed();
            }
            // `if` turns this branch off while nobody waits with a timeout. Without a
            // deadline there is nothing to sleep until, hence the placeholder `now`.
            _ = sleep_until(next_timeout.map_or_else(Instant::now, Deadline::instant).into()), if next_timeout.is_some() => {
                time_out_waiters(&mut store, Instant::now());
            }
        }
    }
}
