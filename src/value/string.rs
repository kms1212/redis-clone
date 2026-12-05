use crate::integer::Integer;

/// A Redis string. Bytes, not `String`: Redis strings are binary safe.
///
/// The bytes are private, and every method that hands the value out makes a new value
/// instead of lending the stored one. Lending `&[u8]` would promise that the string is
/// kept as bytes; real Redis keeps "123" as a number, and this type is free to do the same.
#[derive(Debug, PartialEq)]
pub(crate) struct Str(Vec<u8>);

impl Str {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// A copy of the value. The store keeps its own, and a reply needs bytes it owns,
    /// because the reply leaves the task that owns the store before it is written.
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        self.0.clone()
    }

    /// The value read as a Redis integer, `None` if it is not one (see `Integer::parse`).
    pub(crate) fn to_integer(&self) -> Option<Integer> {
        Integer::parse(&self.0)
    }

    /// Length in bytes.
    // `expect`, not `allow`: once a command calls this, the compiler reports the attribute
    // as no longer needed. Tests do call it, hence `not(test)`.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "every value type answers its size; no command asks a string yet"
        )
    )]
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "every value type answers its size; no command asks a string yet"
        )
    )]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_bytes_gives_back_what_was_stored() {
        // Not text: bytes that are not UTF-8 come back unchanged.
        let string = Str::new(vec![0xff, b'\r', b'\n', 0]);
        assert_eq!(string.to_bytes(), [0xff, b'\r', b'\n', 0]);
    }

    #[test]
    fn to_integer_follows_the_redis_integer_syntax() {
        assert_eq!(
            Str::new(b"-12".to_vec()).to_integer(),
            Some(Integer::from(-12))
        );
        for bytes in [&b"abc"[..], b"05", b""] {
            assert_eq!(Str::new(bytes.to_vec()).to_integer(), None);
        }
    }

    #[test]
    fn len_counts_bytes() {
        let string = Str::new("\u{d55c}\u{ae00}".into());
        assert_eq!(string.len(), 6);
        assert!(!string.is_empty());
        assert!(Str::new(Vec::new()).is_empty());
    }
}
