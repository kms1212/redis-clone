//! What a key can hold: one Rust type per Redis value type, each in its own file.

mod string;

pub(crate) use string::Str;

/// The value stored under one key. Each variant is one Redis type.
#[derive(Debug, PartialEq)]
pub(crate) enum Value {
    Str(Str),
}

impl Value {
    /// The string this value is.
    pub(crate) fn as_str(&self) -> &Str {
        let Self::Str(string) = self;
        string
    }
}
