/// A Redis string. Bytes, not `String`: Redis strings are binary safe.
///
/// The bytes are private, so how a string is kept can change without touching its users.
#[derive(Debug, PartialEq)]
pub(crate) struct Str(Vec<u8>);

impl Str {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}
