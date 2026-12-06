//! Floats in the text form Redis accepts. Like `integer`, every place that reads a float
//! argument goes through here.

/// Real Redis refuses a float argument this long without reading it (`MAX_LONG_DOUBLE_CHARS`).
const MAX_FLOAT_LEN: usize = 5 * 1024;

/// A float in the forms Redis accepts (its `string2ld`, which calls C's `strtold`): decimal
/// (`1.5`, `.5`, `2e3`), hexadecimal (`0x10`, `0x1.8p1`), or `inf` / `infinity`, each with
/// an optional sign. `None` for anything else: spaces, `nan`, and a number too large to hold
/// or so small that it would become 0.
pub(crate) fn parse(bytes: &[u8]) -> Option<f64> {
    if bytes.len() >= MAX_FLOAT_LEN {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    // Rust would accept a second sign below (`+-1`); C does not.
    if unsigned.starts_with(['+', '-']) {
        return None;
    }
    let hex = unsigned
        .strip_prefix("0x")
        .or_else(|| unsigned.strip_prefix("0X"));
    let (magnitude, mantissa) = match hex {
        Some(hex) => parse_hex_float(hex)?,
        None => (
            unsigned.parse::<f64>().ok()?,
            unsigned.split(['e', 'E']).next().unwrap_or(unsigned),
        ),
    };
    if magnitude.is_nan() {
        return None;
    }
    // C reports these two as out of range; Rust quietly returns infinity or 0.
    let infinity_word =
        unsigned.eq_ignore_ascii_case("inf") || unsigned.eq_ignore_ascii_case("infinity");
    if magnitude.is_infinite() && !infinity_word {
        return None;
    }
    let nonzero_digit = mantissa
        .bytes()
        .any(|byte| byte.is_ascii_hexdigit() && byte != b'0');
    if magnitude == 0.0 && nonzero_digit {
        return None;
    }
    Some(if text.starts_with('-') {
        -magnitude
    } else {
        magnitude
    })
}

/// The part after `0x`: hex digits with an optional `.`, then an optional power of two
/// (`p` and a decimal exponent). Returns the value and the digits, without the exponent.
fn parse_hex_float(hex: &str) -> Option<(f64, &str)> {
    let (mantissa, exponent) = match hex.split_once(['p', 'P']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i32>().ok()?),
        None => (hex, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let mut value = 0.0;
    for digit in whole.chars().chain(fraction.chars()) {
        value = value * 16.0 + f64::from(digit.to_digit(16)?);
    }
    // Each digit after the point is worth 2^-4 less than the one before it.
    let fraction_len = i32::try_from(fraction.len()).ok()?;
    Some((value * 2f64.powi(exponent - 4 * fraction_len), mantissa))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_are_read_like_c_strtold() {
        assert_eq!(parse(b"1"), Some(1.0));
        assert_eq!(parse(b"+1.5"), Some(1.5));
        assert_eq!(parse(b"-.5"), Some(-0.5));
        assert_eq!(parse(b"1."), Some(1.0));
        assert_eq!(parse(b"2e3"), Some(2000.0));
        assert_eq!(parse(b"0x10"), Some(16.0));
        assert_eq!(parse(b"0X1.8p1"), Some(3.0));
        assert_eq!(parse(b"-0x.8"), Some(-0.5));
        assert_eq!(parse(b"INF"), Some(f64::INFINITY));
        assert_eq!(parse(b"-infinity"), Some(f64::NEG_INFINITY));
        for bad in [
            &b""[..],
            b" 1",
            b"1 ",
            b"+-1",
            b"abc",
            b"1e",
            b"0x",
            b"0x1p",
            b"0xg",
            b"nan",
            b"1e400",
            b"1e-400",
            b"0x1p-2000",
        ] {
            assert_eq!(parse(bad), None, "{}", bad.escape_ascii());
        }
        // Zero written as zero is fine; only a nonzero number rounding to 0 is refused.
        assert_eq!(parse(b"0e-400"), Some(0.0));
        assert_eq!(parse(&[b'1'; MAX_FLOAT_LEN]), None);
    }
}
