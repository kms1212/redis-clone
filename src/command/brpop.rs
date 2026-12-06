use std::time::Instant;

use super::{
    BlockingSpec, Outcome, ParseError,
    blpop::{blocking_pop, parse_blocking_pop},
};
use crate::{reply::Reply, store::Store, value::End};

/// `BRPOP key [key ...] timeout`: BLPOP from the right end. Tested together with BLPOP.
pub(crate) struct BRPop {
    keys: Vec<Vec<u8>>,
    /// In milliseconds, positive. `None` waits forever.
    timeout: Option<i64>,
}

impl BlockingSpec for BRPop {
    const NAME: &'static [u8] = b"BRPOP";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let (keys, timeout) = parse_blocking_pop(args, Self::NAME)?;
        Ok(Self { keys, timeout })
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Outcome, Reply> {
        blocking_pop(store, self.keys, self.timeout, End::Right, now)
    }
}
