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

/// ECMAScript `Number::toString(10)`: `NaN`, `Infinity`, shortest round-trip digits in plain form
/// for exponents up to 21 and below -6, `1e+21`-style exponent form otherwise. `-0` prints `0`,
/// as `String(-0)` does; callers that need `JSON.stringify`-style `-0` check the sign first.
pub fn js_number_text(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    // `{:e}` without precision prints the shortest digits that round-trip, as ECMAScript requires.
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let k = digits.len() as i64;
    let n = exponent.parse::<i64>().unwrap_or(0) + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        let (head, tail) = digits.split_at(n as usize);
        format!("{head}.{tail}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let exp = n - 1;
        let exp_sign = if exp < 0 { "-" } else { "+" };
        let magnitude = exp.unsigned_abs();
        match digits.split_at(1) {
            (first, "") => format!("{first}e{exp_sign}{magnitude}"),
            (first, rest) => format!("{first}.{rest}e{exp_sign}{magnitude}"),
        }
    };
    format!("{sign}{body}")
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

    #[test]
    fn js_number_text_matches_ecmascript_to_string() {
        assert_eq!(js_number_text(1.5), "1.5");
        assert_eq!(js_number_text(0.1), "0.1");
        assert_eq!(js_number_text(100.0), "100");
        assert_eq!(js_number_text(-0.0), "0");
        assert_eq!(js_number_text(0.000001), "0.000001");
        assert_eq!(js_number_text(1e-7), "1e-7");
        assert_eq!(js_number_text(1e21), "1e+21");
        assert_eq!(js_number_text(1.23e22), "1.23e+22");
        assert_eq!(
            js_number_text(123456789012345680000.0),
            "123456789012345680000"
        );
        assert_eq!(js_number_text(-2.5), "-2.5");
        assert_eq!(js_number_text(f64::NAN), "NaN");
        assert_eq!(js_number_text(f64::NEG_INFINITY), "-Infinity");
    }
}
