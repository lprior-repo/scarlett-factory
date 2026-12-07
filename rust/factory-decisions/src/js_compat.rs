//! JavaScript string semantics the contract schemas rely on: `String.prototype.trim` (and
//! `Number.parseInt`'s leading-whitespace skip), `Buffer.from(s, "base64url")` decoding, and
//! `z.string().max()` counting code points.

/// The characters `String.prototype.trim` removes: WhiteSpace (including U+FEFF) and LineTerminator.
/// Rust's `char::is_whitespace` differs (it keeps U+0085 and drops U+FEFF), so it is not used.
pub fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// `String.prototype.trim`.
pub fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_space)
}

/// `String.prototype.trimStart`, the whitespace skip of `Number.parseInt`.
pub fn js_trim_start(value: &str) -> &str {
    value.trim_start_matches(is_js_space)
}

/// `Buffer.from(value, "base64url").toString("utf8")`: both alphabets are read, `=` ends the input,
/// any other character is skipped, and a trailing partial byte is dropped.
pub fn base64url_lenient(value: &str) -> String {
    let mut bytes = Vec::with_capacity(value.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for c in value.bytes() {
        let sextet = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        acc = (acc << 6) | u32::from(sextet);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `z.string().max(max)` measures code points, not UTF-16 units.
pub fn js_string_len(value: &str) -> usize {
    value.chars().count()
}
