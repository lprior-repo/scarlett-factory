//! JavaScript string semantics the observer-output parsers depend on. ECMAScript `trim()` and the
//! `\s` class use the WhiteSpace and LineTerminator sets, which differ from Rust's
//! `char::is_whitespace` (U+FEFF is trimmed in JS but not in Rust; U+0085 is the reverse).
//! Lengths and slices count UTF-16 code units, as JS `String.length` and `slice` do.

/// ECMAScript WhiteSpace and LineTerminator: the set `\s` and `String.prototype.trim` match.
pub fn is_js_space(ch: char) -> bool {
    matches!(
        ch,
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

/// `String.prototype.trim`.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// `String.prototype.trimStart`, the leading part of `^\s*`.
pub fn js_trim_start(text: &str) -> &str {
    text.trim_start_matches(is_js_space)
}

/// `String.prototype.trimEnd`.
pub fn js_trim_end(text: &str) -> &str {
    text.trim_end_matches(is_js_space)
}

/// `String.prototype.length`: UTF-16 code units.
pub fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// `safeSlice(str, end)` (`@mastra/memory` `dist/src-CHDmfrJu.js:25875`) on a UTF-8 string: the
/// longest prefix of at most `max_units` UTF-16 code units that does not split a surrogate pair.
pub fn safe_slice_units(text: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    for (index, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > max_units {
            return &text[..index];
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_uses_js_whitespace_set() {
        assert_eq!(js_trim("\u{FEFF}title\u{00A0}"), "title");
        assert_eq!(js_trim("\u{0085}title"), "\u{0085}title");
    }

    #[test]
    fn safe_slice_never_splits_a_pair() {
        let text = "a\u{1F600}b";
        assert_eq!(safe_slice_units(text, 2), "a");
        assert_eq!(safe_slice_units(text, 3), "a\u{1F600}");
    }
}
