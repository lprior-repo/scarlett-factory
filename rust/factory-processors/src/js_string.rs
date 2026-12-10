//! JavaScript string semantics the dist's text helpers rely on: the `\s` and `trim` whitespace
//! set, UTF-16 lengths, and the non-`u` case-insensitive `Canonicalize` used by `/i` regexes.

/// The code points JavaScript's `\s` and `String.prototype.trim` treat as whitespace.
/// Rust's `char::is_whitespace` differs (it includes U+0085 and omits U+FEFF).
pub fn is_js_ws(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// `String.prototype.trim()`.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_ws)
}

/// `String.prototype.trimEnd()`.
pub fn js_trim_end(text: &str) -> &str {
    text.trim_end_matches(is_js_ws)
}

/// `text.length`, which counts UTF-16 code units.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The non-`u` `Canonicalize` of a `/i` regex: the single-character uppercase mapping, except
/// that a non-ASCII input never maps to an ASCII result, and multi-character mappings keep the
/// input unchanged.
pub fn canonicalize_ignore_case(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(mapped), None) if (c as u32) < 128 || (mapped as u32) >= 128 => mapped,
        _ => c,
    }
}
