/// A Redis integer: a signed 64-bit number in the text form Redis accepts. Every place that
/// reads a number from bytes goes through this type: RESP lengths and command arguments.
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
}
