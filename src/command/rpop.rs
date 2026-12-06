use std::time::Instant;

use super::{CommandSpec, ParseError, lpop::pop, one_arg};
use crate::{reply::Reply, store::Store, value::End};

/// `RPOP key`. The optional count argument of real Redis is not implemented.
pub(crate) struct RPop {
    key: Vec<u8>,
}

impl CommandSpec for RPop {
    const NAME: &'static [u8] = b"RPOP";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let key = one_arg(args, Self::NAME)?;
        Ok(Self { key })
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        pop(store, self.key, End::Right, now)
    }
}
