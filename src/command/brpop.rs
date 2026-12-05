use std::time::{Duration, Instant};

use super::{
    BlockingSpec, Outcome,
    blpop::{blocking_pop, parse_blocking_pop},
};
use crate::{reply::Reply, store::Store, value::End};

/// `BRPOP key [key ...] timeout`: BLPOP from the right end. Tested together with BLPOP.
pub(crate) struct BRPop {
    keys: Vec<Vec<u8>>,
    /// `None` waits forever.
    timeout: Option<Duration>,
}

impl BlockingSpec for BRPop {
    const NAME: &'static [u8] = b"BRPOP";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, Reply> {
        let (keys, timeout) = parse_blocking_pop(args, Self::NAME)?;
        Ok(Self { keys, timeout })
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Outcome, Reply> {
        blocking_pop(store, self.keys, self.timeout, End::Right, now)
    }
}
