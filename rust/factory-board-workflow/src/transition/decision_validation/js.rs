//! JavaScript string and number semantics the validator depends on: `trim`, UTF-16 lengths,
//! `Number#toString` and the length of `JSON.stringify` output.

use serde_json::Value;

/// Whitespace and line terminators as seen by `String#trim` and the regex `\s`.
pub(super) fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

pub(super) fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}

pub(super) fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// `Number#toString` for a finite number, following ECMAScript's `Number::toString`.
pub(super) fn js_number(x: f64) -> String {
    if x == 0.0 {
        return "0".to_owned();
    }
    if x < 0.0 {
        return format!("-{}", js_number(-x));
    }
    let sci = format!("{x:e}");
    let Some((mantissa, exponent)) = sci.split_once('e') else {
        return sci;
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let n = exponent.parse::<i32>().unwrap_or(0) + 1;
    layout_digits(&digits, n)
}

fn layout_digits(digits: &str, n: i32) -> String {
    let k = digits.len() as i32;
    let split = n.clamp(0, k) as usize;
    if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..split], &digits[split..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let sign = if e < 0 { '-' } else { '+' };
        let head = if k == 1 {
            digits.to_owned()
        } else {
            format!("{}.{}", &digits[..1], &digits[1..])
        };
        format!("{head}e{sign}{}", e.abs())
    }
}

/// Length in UTF-16 units of `JSON.stringify(value)`.
pub(super) fn json_text_len(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Number(n) => n.as_f64().map_or(0, |x| js_number(x).len()),
        Value::String(s) => json_string_len(s),
        Value::Array(items) => {
            let body: usize = items.iter().map(json_text_len).sum();
            2 + body + items.len().saturating_sub(1)
        }
        Value::Object(map) => {
            let body: usize = map
                .iter()
                .map(|(k, v)| json_string_len(k) + 1 + json_text_len(v))
                .sum();
            2 + body + map.len().saturating_sub(1)
        }
    }
}

fn json_string_len(s: &str) -> usize {
    let body: usize = s
        .chars()
        .map(|c| match c {
            '"' | '\\' | '\u{8}' | '\u{9}' | '\u{a}' | '\u{c}' | '\u{d}' => 2,
            c if (c as u32) < 0x20 => 6,
            c => c.len_utf16(),
        })
        .sum();
    2 + body
}
