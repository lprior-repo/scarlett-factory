//! JavaScript whitespace semantics (`String.prototype.trim` and the `\s` class).
//!
//! Rust's `char::is_whitespace` and regex `\s` differ from ECMAScript in two places:
//! ECMAScript includes U+FEFF and excludes U+0085. Every trim and whitespace class in
//! this crate goes through these definitions so the ported behavior matches the original.

/// ECMAScript `\s`, written as a regex character class body (without brackets).
pub const JS_WS_CLASS: &str = r"\t\n\x{0B}\x{0C}\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// Whether `c` matches ECMAScript `\s`.
pub fn is_js_whitespace(c: char) -> bool {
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

/// ECMAScript `String.prototype.trim`.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bom_is_js_whitespace_and_next_line_is_not() {
        assert!(is_js_whitespace('\u{FEFF}'));
        assert!(!is_js_whitespace('\u{85}'));
        assert_eq!(js_trim("\u{FEFF} x \u{2028}"), "x");
    }
}
