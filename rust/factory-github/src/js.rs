//! JavaScript string and number semantics the original webhook relies on.

/// Characters matched by the JavaScript `\s` class and by `String.prototype.trim`.
pub fn is_js_whitespace(c: char) -> bool {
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

/// `String.prototype.trim`.
pub fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_whitespace)
}

pub fn js_number_string(value: f64) -> String {
    ryu_js::Buffer::new().format(value).to_owned()
}

/// JSON number for a JavaScript number: integral values serialize without a fraction.
pub fn json_number(value: f64) -> serde_json::Value {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    if value.fract() == 0.0 && value.abs() <= SAFE {
        return serde_json::Value::from(value as i64);
    }
    serde_json::Number::from_f64(value).map_or(serde_json::Value::Null, serde_json::Value::Number)
}

pub(crate) fn js_to_number(raw: &str) -> f64 {
    let value = js_trim(raw);
    if value.is_empty() {
        return 0.0;
    }
    let radix = match value.as_bytes() {
        [b'0', b'x' | b'X', ..] => Some(16),
        [b'0', b'o' | b'O', ..] => Some(8),
        [b'0', b'b' | b'B', ..] => Some(2),
        _ => None,
    };
    if let Some(radix) = radix {
        return value
            .get(2..)
            .and_then(|digits| radix_number(digits, radix))
            .unwrap_or(f64::NAN);
    }
    let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
    match unsigned.as_bytes().first() {
        Some(b'0'..=b'9' | b'.') => value.parse().unwrap_or(f64::NAN),
        _ if unsigned == "Infinity" && value.starts_with('-') => f64::NEG_INFINITY,
        _ if unsigned == "Infinity" => f64::INFINITY,
        _ => f64::NAN,
    }
}

fn radix_number(digits: &str, radix: u32) -> Option<f64> {
    if digits.is_empty() {
        return None;
    }
    let digit_bits = radix.trailing_zeros();
    let mut top = 0_u64;
    let mut discarded = 0_i32;
    let mut sticky = false;
    for byte in digits.bytes() {
        let digit = u64::from(char::from(byte).to_digit(radix)?);
        if discarded > 0 {
            sticky |= digit != 0;
            discarded = (discarded + digit_bits as i32).min(1024);
        } else {
            top = (top << digit_bits) | digit;
            let extra = (u64::BITS - top.leading_zeros()).saturating_sub(54);
            sticky = top & ((1 << extra) - 1) != 0;
            top >>= extra;
            discarded = extra as i32;
        }
    }
    if top < 1 << 53 {
        return Some(top as f64);
    }
    let high = top >> 1;
    let round_up = top & 1 != 0 && (sticky || high & 1 != 0);
    Some((high + u64::from(round_up)) as f64 * 2.0_f64.powi(discarded + 1))
}
