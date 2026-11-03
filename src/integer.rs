/// A Redis integer: a signed 64-bit number in the text form Redis accepts. Every place that
/// reads a number from bytes goes through this type: RESP lengths, command arguments, and
/// the stored values INCRBY adds to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Integer(i64);

impl Integer {
    /// As strict as Redis's string2ll: no '+', no leading zeros, no "-0", no spaces.
    ///
    /// Returns `None` rather than an error because the message depends on the caller
    /// ("invalid bulk length", "value is not an integer or out of range", ...).
    pub(crate) fn parse(bytes: &[u8]) -> Option<Self> {
        let digits = bytes.strip_prefix(b"-").unwrap_or(bytes);
        let well_formed = match digits {
            [b'0'] => digits.len() == bytes.len(),
            [b'1'..=b'9', rest @ ..] => rest.iter().all(u8::is_ascii_digit),
            _ => false,
        };
        if !well_formed {
            return None;
        }
        // Overflow is rejected here too.
        std::str::from_utf8(bytes).ok()?.parse().ok().map(Self)
    }

    pub(crate) fn get(self) -> i64 {
        self.0
    }

    /// `None` when the sum does not fit in 64 bits.
    pub(crate) fn checked_add(self, other: Self) -> Option<Self> {
        self.0.checked_add(other.0).map(Self)
    }

    /// `None` for i64::MIN, whose negation does not fit in 64 bits.
    pub(crate) fn checked_neg(self) -> Option<Self> {
        self.0.checked_neg().map(Self)
    }

    /// The text form, which `parse` accepts back: a result stored by INCRBY stays a valid
    /// Redis integer for the next INCRBY.
    pub(crate) fn to_bytes(self) -> Vec<u8> {
        self.0.to_string().into_bytes()
    }
}

/// Every i64 is a Redis integer; only text needs checking.
impl From<i64> for Integer {
    fn from(value: i64) -> Self {
        Self(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_is_as_strict_as_redis() {
        for (input, expected) in [(&b"0"[..], 0), (b"7", 7), (b"-12", -12)] {
            assert_eq!(Integer::parse(input), Some(Integer(expected)));
        }
        for input in [
            &b""[..],
            b"-",
            b"+1",
            b"05",
            b"-0",
            b" 1",
            b"1 ",
            b"99999999999999999999",
        ] {
            assert_eq!(Integer::parse(input), None, "{}", input.escape_ascii());
        }
    }

    #[test]
    fn checked_add_refuses_to_leave_64_bits() {
        let max = Integer(i64::MAX);
        let min = Integer(i64::MIN);
        assert_eq!(max.checked_add(Integer(0)), Some(max));
        assert_eq!(max.checked_add(Integer(1)), None);
        assert_eq!(min.checked_add(Integer(-1)), None);
        assert_eq!(Integer(10).checked_add(min), Some(Integer(i64::MIN + 10)));
    }

    #[test]
    fn checked_neg_refuses_only_the_minimum() {
        assert_eq!(Integer(5).checked_neg(), Some(Integer(-5)));
        assert_eq!(Integer(i64::MAX).checked_neg(), Some(Integer(-i64::MAX)));
        assert_eq!(Integer(i64::MIN).checked_neg(), None);
    }

    #[test]
    fn to_bytes_parses_back_to_the_same_integer() {
        for value in [0, 7, -12, i64::MAX, i64::MIN] {
            let bytes = Integer(value).to_bytes();
            assert_eq!(Integer::parse(&bytes), Some(Integer(value)), "{value}");
        }
        assert_eq!(Integer(-9).to_bytes(), b"-9");
    }
}
