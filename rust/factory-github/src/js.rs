//! JavaScript string and number semantics the original webhook relies on.

use serde_json::Value;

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
            .map_or(f64::NAN, |digits| radix_number(digits, radix));
    }
    let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
    match unsigned.as_bytes().first() {
        Some(b'0'..=b'9' | b'.') => value.parse().unwrap_or(f64::NAN),
        _ if unsigned == "Infinity" && value.starts_with('-') => f64::NEG_INFINITY,
        _ if unsigned == "Infinity" => f64::INFINITY,
        _ => f64::NAN,
    }
}

/// JS `String(number)` for any number, including `NaN` and the infinities.
pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else if value.is_infinite() {
        if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned()
    } else {
        js_number_string(value)
    }
}

/// JS truthiness for a JSON value; an absent property is falsy.
pub fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// JS template-literal conversion of a property read: an absent property is `undefined`.
pub fn js_to_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number_to_string(number.as_f64().unwrap_or(f64::NAN)),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => array_text(items),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

/// JS `Number(value)` for a property read: an absent property and objects are `NaN`.
pub fn js_number_of(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Object(_)) => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => string_to_number(text),
        Some(Value::Array(items)) => string_to_number(&array_text(items)),
    }
}

/// JS `String(array)`: elements joined with `,`, with `null` as empty.
fn array_text(items: &[Value]) -> String {
    items
        .iter()
        .map(|item| match item {
            Value::Null => String::new(),
            Value::Array(inner) => array_text(inner),
            other => js_to_string(Some(other)),
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// JS `Number(text)`: whitespace-trimmed; `0x`/`0o`/`0b` radix forms, decimal and `Infinity`.
/// Anything else is `NaN`, and the empty string is `0`.
pub fn string_to_number(text: &str) -> f64 {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = trimmed.strip_prefix(prefix) {
            return radix_number(digits, radix);
        }
    }
    match trimmed {
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ if is_decimal_literal(trimmed) => trimmed.parse().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

/// Radix-form `Number(digits)`: the digits accumulate as an exact integer, then round once to the
/// nearest f64 with ties to even, as StringToNumber does. Folding in f64 would round early.
fn radix_number(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() {
        return f64::NAN;
    }
    let mut value = ExactUint::default();
    for c in digits.chars() {
        match c.to_digit(radix) {
            Some(digit) => value.mul_add(radix, digit),
            None => return f64::NAN,
        }
    }
    value.to_f64_round_even()
}

/// Little-endian base-2^32 unsigned integer, enough for radix literals of any length.
#[derive(Default)]
struct ExactUint {
    limbs: Vec<u32>,
}

impl ExactUint {
    fn mul_add(&mut self, factor: u32, addend: u32) {
        let mut carry = u64::from(addend);
        for limb in &mut self.limbs {
            let product = u64::from(*limb) * u64::from(factor) + carry;
            *limb = product as u32;
            carry = product >> 32;
        }
        if carry != 0 {
            self.limbs.push(carry as u32);
        }
    }

    fn bit_len(&self) -> u64 {
        self.limbs.last().map_or(0, |top| {
            32 * (self.limbs.len() as u64 - 1) + u64::from(32 - top.leading_zeros())
        })
    }

    fn bit(&self, index: u64) -> bool {
        let limb = self.limbs.get((index / 32) as usize).copied().unwrap_or(0);
        (limb >> (index % 32)) & 1 == 1
    }

    /// True when any bit below `index` is set.
    fn any_bit_below(&self, index: u64) -> bool {
        let whole = (index / 32) as usize;
        let partial = index % 32;
        self.limbs.iter().take(whole).any(|&limb| limb != 0)
            || (partial != 0
                && self
                    .limbs
                    .get(whole)
                    .is_some_and(|&limb| limb & ((1_u32 << partial) - 1) != 0))
    }

    fn to_f64_round_even(&self) -> f64 {
        let bits = self.bit_len();
        if bits <= 53 {
            let exact = self
                .limbs
                .iter()
                .rev()
                .fold(0_u64, |acc, &limb| (acc << 32) | u64::from(limb));
            return exact as f64;
        }
        let mut shift = bits - 53;
        let mut mantissa = (shift..bits)
            .rev()
            .fold(0_u64, |acc, index| (acc << 1) | u64::from(self.bit(index)));
        let guard = self.bit(shift - 1);
        let sticky = self.any_bit_below(shift - 1);
        if guard && (sticky || mantissa & 1 == 1) {
            mantissa += 1;
            if mantissa == 1 << 53 {
                mantissa >>= 1;
                shift += 1;
            }
        }
        // `mantissa` is below 2^53, so the conversion is exact; the power of two overflows to
        // infinity exactly when the rounded value reaches 2^1024.
        mantissa as f64 * 2_f64.powi(i32::try_from(shift).unwrap_or(i32::MAX))
    }
}

/// StrDecimalLiteral: optional sign, digits with at most one point, optional exponent.
fn is_decimal_literal(text: &str) -> bool {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(at) => (&unsigned[..at], Some(&unsigned[at + 1..])),
        None => (unsigned, None),
    };
    let exponent_ok = exponent.is_none_or(|exp| {
        let digits = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    });
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digit_count = whole.len() + fraction.len();
    let all_digits = whole
        .bytes()
        .chain(fraction.bytes())
        .all(|b| b.is_ascii_digit());
    exponent_ok && digit_count > 0 && all_digits
}

#[cfg(test)]
mod tests {
    use super::string_to_number;

    /// Expected values are `Number(text)` results from Node 24.14.0 (ECMAScript StringToNumber).
    #[test]
    fn radix_forms_round_once_like_number() {
        let fixed: [(&str, f64); 22] = [
            ("0x200000000000011", 144_115_188_075_855_904.0),
            ("0x200000000000001", 2_f64.powi(57)),
            ("0x2000000000000001", 2_f64.powi(61)),
            ("0x1f", 31.0),
            ("0X1F", 31.0),
            ("  0x1f  ", 31.0),
            ("0xf", 15.0),
            ("0x0", 0.0),
            ("0x", f64::NAN),
            ("0xg", f64::NAN),
            ("-0x1f", f64::NAN),
            ("+0x1f", f64::NAN),
            ("0x1fffffffffffff", 9_007_199_254_740_991.0),
            ("0x20000000000000", 9_007_199_254_740_992.0),
            ("0x20000000000001", 9_007_199_254_740_992.0),
            ("0x20000000000002", 9_007_199_254_740_994.0),
            ("0x20000000000003", 9_007_199_254_740_996.0),
            ("0x20000000000005", 9_007_199_254_740_996.0),
            ("0x1fffffffffffffff", 2_f64.powi(61)),
            ("0o777777777777777777777", 2_f64.powi(63)),
            ("0o1000000000000000000001", 2_f64.powi(63)),
            (
                "0b11111111111111111111111111111111111111111111111111111",
                9_007_199_254_740_991.0,
            ),
        ];
        let generated: [(String, f64); 11] = [
            (format!("0x{}", "f".repeat(256)), f64::INFINITY),
            (format!("0x{}", "f".repeat(255)), 2_f64.powi(1020)),
            (format!("0x1{}", "0".repeat(255)), 2_f64.powi(1020)),
            (format!("0x1{}", "0".repeat(256)), f64::INFINITY),
            (
                format!("0x{}", "1".repeat(100)),
                1.721_499_918_724_605_7e119,
            ),
            (format!("0b{}", "1".repeat(54)), 2_f64.powi(54)),
            (format!("0b{}", "1".repeat(1100)), f64::INFINITY),
            (format!("0b1{}1", "0".repeat(53)), 2_f64.powi(54)),
            (format!("0b1{}11", "0".repeat(52)), 2_f64.powi(54) + 4.0),
            (format!("0b1{}111", "0".repeat(51)), 2_f64.powi(54) + 8.0),
            (
                format!("0x2{}1{}", "0".repeat(13), "0".repeat(200)),
                9.609_621_540_870_016e257,
            ),
        ];
        let cases = fixed
            .iter()
            .map(|(text, expected)| ((*text).to_owned(), *expected))
            .chain(generated);
        for (text, expected) in cases {
            let actual = string_to_number(&text);
            assert!(
                actual.to_bits() == expected.to_bits() || (actual.is_nan() && expected.is_nan()),
                "{text:?}: got {actual:?}, expected {expected:?}"
            );
        }
    }
}
