use std::time::Instant;

use super::{CommandSpec, key_and_more, lpush::push, ParseError};
use crate::{reply::Reply, store::Store, value::End};

/// `RPUSH key element [element ...]`
pub(crate) struct RPush {
    key: Vec<u8>,
    elements: Vec<Vec<u8>>,
}

impl CommandSpec for RPush {
    const NAME: &'static [u8] = b"RPUSH";

    fn parse(args: Vec<Vec<u8>>) -> Result<Self, ParseError> {
        let (key, elements) = key_and_more(args, Self::NAME)?;
        Ok(Self { key, elements })
    }

    fn execute(self, store: &mut Store, now: Instant) -> Result<Reply, Reply> {
        push(store, self.key, self.elements, End::Right, now)
    }
}
