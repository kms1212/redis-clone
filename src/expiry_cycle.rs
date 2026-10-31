use std::time::{Duration, Instant};

use tokio::time::{MissedTickBehavior, interval};

use crate::db::Db;

/// How often expired keys are removed. Real Redis runs its cycle 10 times a second (`hz 10`).
const PERIOD: Duration = Duration::from_millis(100);

/// Removes expired keys that nobody reads, which lazy expiry alone would keep in memory
/// forever. Runs until the server stops.
pub(crate) async fn run(db: Db) {
    let mut ticks = interval(PERIOD);
    // If a cycle runs late, just wait a full period again instead of firing a burst to catch up.
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        // A statement of its own: the guard is dropped here, before the next `.await`.
        db.lock().remove_expired(Instant::now());
    }
}
