//! What a key can hold: one Rust type per Redis value type, each in its own file.

mod hash;
mod list;
mod string;

pub(crate) use hash::Hash;
pub(crate) use list::{End, List};
pub(crate) use string::Str;

/// The value stored under one key. Each variant is one Redis type.
#[derive(Debug, PartialEq)]
pub(crate) enum Value {
    Str(Str),
    List(List),
    Hash(Hash),
}

/// A command asked for one Redis type and the key holds another.
#[derive(Debug, PartialEq)]
pub(crate) struct WrongType;

/// A value type that holds other values (a list, a hash). For these, empty means missing:
/// a command may start one from nothing, and one left empty is removed with its key.
/// `Keyspace::update_collection` keeps those rules once for every such type.
///
/// `Default` is the empty value a missing key starts as.
pub(crate) trait Collection: Default {
    fn is_empty(&self) -> bool;
    /// The value of this type held by `value`, or `WrongType`.
    fn from_value_mut(value: &mut Value) -> Result<&mut Self, WrongType>;
    fn into_value(self) -> Value;
}

/// A command says which type it works on by calling one of these, and gets `WrongType`
/// when the key holds something else. There is no way to the data that skips the check.
///
/// Every variant is listed in every `match`, with no `_` arm: adding a Redis type stops
/// compiling here until each method says what to do with it.
impl Value {
    /// The name TYPE replies with.
    pub(crate) fn type_name(&self) -> &'static str {
        match self {
            Self::Str(_) => "string",
            Self::List(_) => "list",
            Self::Hash(_) => "hash",
        }
    }

    pub(crate) fn as_str(&self) -> Result<&Str, WrongType> {
        match self {
            Self::Str(string) => Ok(string),
            Self::List(_) | Self::Hash(_) => Err(WrongType),
        }
    }

    pub(crate) fn as_list(&self) -> Result<&List, WrongType> {
        match self {
            Self::List(list) => Ok(list),
            Self::Str(_) | Self::Hash(_) => Err(WrongType),
        }
    }

    pub(crate) fn as_list_mut(&mut self) -> Result<&mut List, WrongType> {
        match self {
            Self::List(list) => Ok(list),
            Self::Str(_) | Self::Hash(_) => Err(WrongType),
        }
    }

    pub(crate) fn as_hash(&self) -> Result<&Hash, WrongType> {
        match self {
            Self::Hash(hash) => Ok(hash),
            Self::Str(_) | Self::List(_) => Err(WrongType),
        }
    }

    pub(crate) fn as_hash_mut(&mut self) -> Result<&mut Hash, WrongType> {
        match self {
            Self::Hash(hash) => Ok(hash),
            Self::Str(_) | Self::List(_) => Err(WrongType),
        }
    }
}
