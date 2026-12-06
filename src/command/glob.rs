//! Glob patterns for KEYS and SCAN MATCH, with the rules of real Redis (`stringmatchlen` in
//! util.c): `*` any run of bytes, `?` one byte, `[abc]` / `[^abc]` / `[a-z]` one byte from
//! a class, `\` takes the next byte literally. Bytes, not characters: keys need not be UTF-8.

/// Deeper than this, real Redis gives up and reports no match. Each `*` recurses once, so
/// without a limit a pattern of many stars could overflow the stack.
const MAX_DEPTH: usize = 1000;

/// Whether `key` matches `pattern`, as KEYS and SCAN MATCH decide it: `*` alone matches
/// every key without looking, as in real Redis. The glob rules alone would not match the
/// empty key with it.
pub(super) fn matches_key(pattern: &[u8], key: &[u8]) -> bool {
    pattern == b"*" || matches(pattern, key)
}

fn matches(pattern: &[u8], string: &[u8]) -> bool {
    let mut give_up = false;
    match_from(pattern, string, 0, &mut give_up)
}

/// `give_up` is set once a `*` has tried every remaining length of `string` and failed: an
/// earlier `*` that tries a shorter length would only leave a longer `string` for the same
/// rest of the pattern, which cannot match either. Without this, a pattern like `*a*a*a*b`
/// takes exponential time. Real Redis prunes the same way.
fn match_from(mut pattern: &[u8], mut string: &[u8], depth: usize, give_up: &mut bool) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    while let (Some(&p), Some(&s)) = (pattern.first(), string.first()) {
        match p {
            b'*' => {
                // A run of stars is one star.
                while pattern.get(1) == Some(&b'*') {
                    pattern = &pattern[1..];
                }
                if pattern.len() == 1 {
                    return true;
                }
                while !string.is_empty() {
                    if match_from(&pattern[1..], string, depth + 1, give_up) {
                        return true;
                    }
                    if *give_up {
                        return false;
                    }
                    string = &string[1..];
                }
                *give_up = true;
                return false;
            }
            b'?' => {}
            b'[' => {
                let (matched, end) = match_class(pattern, s);
                if !matched {
                    return false;
                }
                // `end` is the class's last byte, skipped just below like any other.
                pattern = &pattern[end..];
            }
            b'\\' if pattern.len() >= 2 => {
                pattern = &pattern[1..];
                if pattern[0] != s {
                    return false;
                }
            }
            _ => {
                if p != s {
                    return false;
                }
            }
        }
        pattern = &pattern[1..];
        string = &string[1..];
        if string.is_empty() {
            // Trailing stars match the empty rest.
            while pattern.first() == Some(&b'*') {
                pattern = &pattern[1..];
            }
            break;
        }
    }
    pattern.is_empty() && string.is_empty()
}

/// Matches `byte` against the class that `pattern` starts with (at its `[`). Returns
/// whether it matched, and where the class ends: the index of its `]`, or of the pattern's
/// last byte if no `]` closes it, which real Redis then reads as the end of the class.
fn match_class(pattern: &[u8], byte: u8) -> (bool, usize) {
    let mut i = 1;
    let negate = pattern.get(i) == Some(&b'^');
    if negate {
        i += 1;
    }
    let mut matched = false;
    loop {
        match pattern.get(i) {
            Some(b'\\') if i + 1 < pattern.len() => {
                i += 1;
                matched |= pattern[i] == byte;
            }
            Some(b']') => break,
            None => {
                i -= 1;
                break;
            }
            // A range. Its ends may come in either order: `[z-a]` is `[a-z]`.
            Some(&start) if i + 2 < pattern.len() && pattern[i + 1] == b'-' => {
                let end = pattern[i + 2];
                matched |= (start.min(end)..=start.max(end)).contains(&byte);
                i += 2;
            }
            Some(&other) => matched |= other == byte,
        }
        i += 1;
    }
    (matched != negate, i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_what_real_redis_matches() {
        // Every row was checked with KEYS against real Redis 8 holding exactly these keys.
        let keys: [&[u8]; 9] = [
            b"a", b"ab", b"a]", b"a-", b"[", b"a\\", b"b", b"abc", b"a*c",
        ];
        let cases: [(&[u8], &[&[u8]]); 19] = [
            (b"a[", &[]),
            (b"a[b", &[b"ab"]),
            (b"[", &[]),
            (b"a[]", &[]),
            (b"a[]]", &[]),
            (b"a[-]", &[b"a-"]),
            (b"a[z-a]", &[b"ab"]),
            (b"a[b-]", &[b"ab", b"a]"]),
            (b"a\\", &[b"a\\"]),
            (b"a\\\\", &[b"a\\"]),
            (b"[\\]", &[]),
            (b"a**c", &[b"abc", b"a*c"]),
            (b"a\\*c", &[b"a*c"]),
            (b"[[]", &[b"["]),
            (b"?", &[b"a", b"[", b"b"]),
            (b"??", &[b"ab", b"a]", b"a-", b"a\\"]),
            (b"*b", &[b"ab", b"b"]),
            (b"a[^]", &[b"ab", b"a]", b"a-", b"a\\"]),
            (b"a[^b]", &[b"a]", b"a-", b"a\\"]),
        ];
        for (pattern, expected) in cases {
            let found: Vec<&[u8]> = keys
                .into_iter()
                .filter(|key| matches(pattern, key))
                .collect();
            assert_eq!(found, expected, "{}", pattern.escape_ascii());
        }
    }

    #[test]
    fn classes_ranges_and_stars() {
        let words: [&[u8]; 6] = [b"hello", b"hallo", b"hxllo", b"hllo", b"heeeello", b"h[e"];
        let cases: [(&[u8], &[&[u8]]); 6] = [
            (b"h?llo", &[b"hello", b"hallo", b"hxllo"]),
            (
                b"h*llo",
                &[b"hello", b"hallo", b"hxllo", b"hllo", b"heeeello"],
            ),
            (b"h[ae]llo", &[b"hello", b"hallo"]),
            (b"h[^e]llo", &[b"hallo", b"hxllo"]),
            (b"h[a-b]llo", &[b"hallo"]),
            (b"h\\[e", &[b"h[e"]),
        ];
        for (pattern, expected) in cases {
            let found: Vec<&[u8]> = words
                .into_iter()
                .filter(|word| matches(pattern, word))
                .collect();
            assert_eq!(found, expected, "{}", pattern.escape_ascii());
        }
    }

    #[test]
    fn many_stars_neither_hang_nor_overflow_the_stack() {
        let mut slow = b"*a".repeat(30);
        slow.push(b'b');
        assert!(!matches(&slow, &[b'a'; 100]));
        // 1500 nested stars: past the depth limit, so no match, as in real Redis.
        assert!(!matches(&b"*a".repeat(1500), &[b'a'; 2000]));
        assert!(matches(&b"*a".repeat(900), &[b'a'; 2000]));
    }
}
