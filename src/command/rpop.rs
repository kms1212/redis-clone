use std::time::Instant;

use super::{
    CommandSpec,
    lpop::{parse_pop, pop},
};
use crate::{reply::Reply, store::Store, value::End};

/// `RPOP key`. The optional count argument of real Redis is not implemented.
pub(crate) struct RPop {
    key: Vec<u8>,
}

impl CommandSpec for RPop {
    const NAME: &'static [u8] = b"RPOP";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, Reply> {
        let key = parse_pop(args, Self::NAME)?;
        Ok(Self { key })
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        pop(store, self.key, End::Right, now)
    }
}
