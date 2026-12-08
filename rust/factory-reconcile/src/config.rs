//! `reconciliation-config.js`: `optionalPositiveInteger`, with the JavaScript `Number(string)`
//! conversion it relies on.

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// JavaScript `String.prototype.trim` whitespace and line-terminator set.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

fn radix_value(digits: &str, radix: u32) -> Option<f64> {
    if digits.is_empty() {
        return None;
    }
    let mut value = 0.0_f64;
    for c in digits.chars() {
        let digit = c.to_digit(radix)?;
        value = value * f64::from(radix) + f64::from(digit);
    }
    Some(value)
}

/// `Number(text)` for a string: whitespace-trimmed; empty is 0; `0x`/`0o`/`0b` prefixes (no sign);
/// otherwise a StrDecimalLiteral. Anything else is NaN.
pub fn js_to_number(text: &str) -> f64 {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    let radix = match trimmed.get(..2) {
        Some("0x" | "0X") => Some((16, &trimmed[2..])),
        Some("0o" | "0O") => Some((8, &trimmed[2..])),
        Some("0b" | "0B") => Some((2, &trimmed[2..])),
        _ => None,
    };
    if let Some((radix, digits)) = radix {
        return radix_value(digits, radix).unwrap_or(f64::NAN);
    }
    let (sign, unsigned) = match trimmed.as_bytes().first() {
        Some(b'+') => (1.0, &trimmed[1..]),
        Some(b'-') => (-1.0, &trimmed[1..]),
        _ => (1.0, trimmed),
    };
    if unsigned == "Infinity" {
        return sign * f64::INFINITY;
    }
    if is_decimal_literal(unsigned) {
        unsigned
            .parse::<f64>()
            .map_or(f64::NAN, |value| sign * value)
    } else {
        f64::NAN
    }
}

/// `digits [. digits] [e|E [+|-] digits]` with at least one mantissa digit and, when an exponent
/// marker is present, at least one exponent digit. Rejects `inf`, `nan`, and other forms Rust's
/// `f64` parser accepts but JavaScript's `Number` does not.
fn is_decimal_literal(text: &str) -> bool {
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(index) => (&text[..index], Some(&text[index + 1..])),
        None => (text, None),
    };
    let (whole, fraction) = match mantissa.find('.') {
        Some(index) => (&mantissa[..index], Some(&mantissa[index + 1..])),
        None => (mantissa, None),
    };
    let fraction_digits = fraction.unwrap_or("");
    let mantissa_ok = whole
        .bytes()
        .chain(fraction_digits.bytes())
        .any(|b| b.is_ascii_digit())
        && whole.bytes().all(|b| b.is_ascii_digit())
        && fraction_digits.bytes().all(|b| b.is_ascii_digit());
    let exponent_ok = exponent.is_none_or(|exp| {
        let digits = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    });
    mantissa_ok && exponent_ok
}

/// `optionalPositiveInteger(value)`: the value as a safe positive integer, else `None`.
/// `None` stands for JavaScript `undefined` (an absent setting).
pub fn optional_positive_integer(value: Option<&str>) -> Option<u64> {
    let parsed = value.map_or(f64::NAN, js_to_number);
    if parsed.fract() == 0.0 && parsed.abs() <= MAX_SAFE_INTEGER && parsed > 0.0 {
        // Integral, positive, and at most 2^53 - 1, so the cast is exact.
        Some(parsed as u64)
    } else {
        None
    }
}
