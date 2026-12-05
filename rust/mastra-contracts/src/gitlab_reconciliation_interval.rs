//! Pure parsing and precedence rules for GitLab reconciliation intervals.

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Mirrors `optionalPositiveInteger`: parse JavaScript numeric text and accept only
/// positive safe integers. Missing or invalid values resolve to `None`.
pub fn optional_positive_integer(value: Option<&str>) -> Option<u64> {
    let text = value?.trim_matches(js_whitespace);
    let number = javascript_number(text)?;
    if number.is_finite()
        && number > 0.0
        && number <= MAX_SAFE_INTEGER as f64
        && number.fract() == 0.0
    {
        Some(number as u64)
    } else {
        None
    }
}

/// Applies GitLab's primary/legacy environment-variable precedence without reading env.
/// A non-whitespace primary value wins even when its numeric contents are invalid.
pub fn gitlab_reconciliation_interval(primary: Option<&str>, legacy: Option<&str>) -> Option<u64> {
    let selected = match primary {
        Some(value) if !value.trim_matches(js_whitespace).is_empty() => Some(value),
        _ => legacy,
    };
    optional_positive_integer(selected)
}

fn javascript_number(text: &str) -> Option<f64> {
    if text.is_empty() {
        return Some(0.0);
    }
    if matches!(text.as_bytes().first(), Some(b'+') | Some(b'-')) {
        return decimal_number(text);
    }
    radix_number(text.as_bytes(), b'x', b'X', 16)
        .or_else(|| radix_number(text.as_bytes(), b'b', b'B', 2))
        .or_else(|| radix_number(text.as_bytes(), b'o', b'O', 8))
        .or_else(|| decimal_number(text))
}

fn radix_number(bytes: &[u8], lower: u8, upper: u8, radix: u32) -> Option<f64> {
    if bytes.first() != Some(&b'0') || bytes.get(1).is_none() {
        return None;
    }
    let prefix = bytes.get(1).copied()?;
    if prefix != lower && prefix != upper {
        return None;
    }
    let digits = bytes.get(2..)?;
    if digits.is_empty() {
        return None;
    }
    let value = digits.iter().try_fold(0_u64, |total, digit| {
        let digit = match digit {
            b'0'..=b'9' => u32::from(*digit - b'0'),
            b'a'..=b'f' => u32::from(*digit - b'a') + 10,
            b'A'..=b'F' => u32::from(*digit - b'A') + 10,
            _ => return None,
        };
        if digit >= radix {
            return None;
        }
        let next = total
            .checked_mul(u64::from(radix))?
            .checked_add(u64::from(digit))?;
        (next <= MAX_SAFE_INTEGER).then_some(next)
    })?;
    Some(value as f64)
}

fn decimal_number(text: &str) -> Option<f64> {
    let body = text
        .strip_prefix('+')
        .or_else(|| text.strip_prefix('-'))
        .unwrap_or(text);
    if body.is_empty() {
        return None;
    }
    let mut parts = body.split(['e', 'E']);
    let significand = parts.next()?;
    let exponent = parts.next();
    if parts.next().is_some() {
        return None;
    }
    if let Some(exponent) = exponent {
        let exponent = exponent
            .strip_prefix('+')
            .or_else(|| exponent.strip_prefix('-'))
            .unwrap_or(exponent);
        if exponent.is_empty() || !exponent.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
    }
    let mut point_parts = significand.split('.');
    let whole = point_parts.next()?;
    let fraction = point_parts.next();
    if point_parts.next().is_some() {
        return None;
    }
    let whole_digits = whole.bytes().all(|byte| byte.is_ascii_digit());
    let fraction_digits =
        fraction.is_some_and(|digits| digits.bytes().all(|byte| byte.is_ascii_digit()));
    let has_digit = !whole.is_empty() || fraction.is_some_and(|digits| !digits.is_empty());
    if !has_digit
        || (!whole_digits && !whole.is_empty())
        || (fraction.is_some() && !fraction_digits)
    {
        return None;
    }
    text.parse::<f64>().ok()
}

fn js_whitespace(character: char) -> bool {
    matches!(character, '\u{0009}'..='\u{000d}' | ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
        | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

#[cfg(test)]
mod tests {
    use super::{gitlab_reconciliation_interval, optional_positive_integer};

    #[test]
    fn parses_js_whitespace_decimal_and_radix_forms() {
        assert_eq!(optional_positive_integer(None), None);
        assert_eq!(
            optional_positive_integer(Some(" \u{feff}42\u{2003}")),
            Some(42)
        );
        assert_eq!(optional_positive_integer(Some("1.2e2")), Some(120));
        assert_eq!(optional_positive_integer(Some("0x2a")), Some(42));
        assert_eq!(optional_positive_integer(Some("0b101010")), Some(42));
        assert_eq!(optional_positive_integer(Some("0o52")), Some(42));
    }

    #[test]
    fn rejects_nonpositive_unsafe_and_malformed_numbers() {
        for value in [
            "",
            "0",
            "-1",
            "1.5",
            "Infinity",
            "NaN",
            "0x",
            "+0x2a",
            "1e",
            "1e2e3",
            "9007199254740992",
        ] {
            assert_eq!(optional_positive_integer(Some(value)), None, "{value:?}");
        }
        assert_eq!(
            optional_positive_integer(Some("9007199254740991")),
            Some(9_007_199_254_740_991)
        );
    }

    #[test]
    fn primary_nonblank_value_wins_and_blank_primary_uses_legacy() {
        assert_eq!(
            gitlab_reconciliation_interval(Some("  "), Some("17")),
            Some(17)
        );
        assert_eq!(
            gitlab_reconciliation_interval(Some(" 23 "), Some("17")),
            Some(23)
        );
        assert_eq!(
            gitlab_reconciliation_interval(Some("invalid"), Some("17")),
            None
        );
        assert_eq!(gitlab_reconciliation_interval(None, Some("17")), Some(17));
        assert_eq!(gitlab_reconciliation_interval(None, None), None);
    }
}
