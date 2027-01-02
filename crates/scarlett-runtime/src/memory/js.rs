pub use scarlett_core::domain::js_text::is_whitespace as is_js_space;

pub fn trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

pub fn js_trim(text: &str) -> &str {
    trim(text)
}

pub fn js_trim_start(text: &str) -> &str {
    text.trim_start_matches(is_js_space)
}

pub fn js_trim_end(text: &str) -> &str {
    text.trim_end_matches(is_js_space)
}

pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub fn to_number(text: &str) -> f64 {
    let text = trim(text);
    if text.is_empty() {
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
        if let Some(digits) = text.strip_prefix(prefix) {
            return parse_radix(digits, radix);
        }
    }
    match text {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if is_decimal_literal(text) {
        match text.parse::<f64>() {
            Ok(value) => value,
            Err(_) => f64::NAN,
        }
    } else {
        f64::NAN
    }
}

fn parse_radix(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() {
        return f64::NAN;
    }
    match digits.chars().try_fold(0.0_f64, |acc, ch| {
        ch.to_digit(radix)
            .map(|digit| acc * f64::from(radix) + f64::from(digit))
    }) {
        Some(value) => value,
        None => f64::NAN,
    }
}

fn is_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        index += 1;
    }
    let mut mantissa_digits = 0;
    for _ in 0..bytes.len() {
        if !bytes.get(index).is_some_and(u8::is_ascii_digit) {
            break;
        }
        index += 1;
        mantissa_digits += 1;
    }
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        for _ in index..bytes.len() {
            if !bytes.get(index).is_some_and(u8::is_ascii_digit) {
                break;
            }
            index += 1;
            mantissa_digits += 1;
        }
    }
    if mantissa_digits == 0 {
        return false;
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+' | b'-')) {
            index += 1;
        }
        let exponent_start = index;
        for _ in index..bytes.len() {
            if !bytes.get(index).is_some_and(u8::is_ascii_digit) {
                break;
            }
            index += 1;
        }
        if index == exponent_start {
            return false;
        }
    }
    index == bytes.len()
}
