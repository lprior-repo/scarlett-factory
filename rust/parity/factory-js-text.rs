//! Text boundaries shared by Factory's JavaScript-compatible query parsers.

/// ECMAScript WhiteSpace and LineTerminator, not Unicode's White_Space property.
pub(super) fn is_whitespace(c: char) -> bool {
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

/// `Number.MAX_SAFE_INTEGER`, the bound of zod's `z.coerce.number().int()`.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// `z.coerce.number().int().min(1)` over the query value, with zod's issue messages.
///
/// Each issue is `expectedRevision: <message>`, joined by `"; "` as the vendor's `issueMessage` does.
pub(super) fn parse_expected_revision(raw: Option<&str>) -> Result<i64, String> {
    expected_revision_number(js_number(raw))
}

/// `z.number().int().min(1)` over a JSON body, without query-string coercion.
pub(super) fn parse_json_expected_revision(raw: Option<&serde_json::Value>) -> Result<i64, String> {
    use serde_json::Value;

    match raw {
        Some(Value::Number(number)) => {
            expected_revision_number(number.as_f64().unwrap_or(f64::NAN))
        }
        value => Err(format!(
            "expectedRevision: Invalid input: expected number, received {}",
            json_type(value)
        )),
    }
}

pub(super) fn json_type(raw: Option<&serde_json::Value>) -> &'static str {
    use serde_json::Value;

    match raw {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn expected_revision_number(number: f64) -> Result<i64, String> {
    let issue = |message: &str| format!("expectedRevision: {message}");
    if number.is_nan() {
        return Err(issue("Invalid input: expected number, received NaN"));
    }
    if number.is_infinite() {
        let received = if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        };
        return Err(issue(&format!(
            "Invalid input: expected number, received {received}"
        )));
    }
    if number.fract() != 0.0 {
        return Err(issue("Invalid input: expected int, received number"));
    }
    if number > MAX_SAFE_INTEGER {
        return Err(issue("Too big: expected int to be <=9007199254740991"));
    }
    let mut issues = Vec::new();
    if number < -MAX_SAFE_INTEGER {
        issues.push(issue("Too small: expected int to be >=-9007199254740991"));
    }
    if number < 1.0 {
        issues.push(issue("Too small: expected number to be >=1"));
    }
    if issues.is_empty() {
        return Ok(number as i64);
    }
    Err(issues.join("; "))
}

/// JavaScript `Number(text)` for the query value. Absent is `NaN`, as `Number(undefined)` is.
pub(super) fn js_number(raw: Option<&str>) -> f64 {
    let Some(raw) = raw else {
        return f64::NAN;
    };
    let text = raw.trim_matches(is_whitespace);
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
            return radix_value(digits, radix);
        }
    }
    decimal_value(text)
}

fn radix_value(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() {
        return f64::NAN;
    }
    let mut value = 0.0_f64;
    for c in digits.chars() {
        let Some(digit) = c.to_digit(radix) else {
            return f64::NAN;
        };
        value = value * f64::from(radix) + f64::from(digit);
    }
    value
}

/// The StrDecimalLiteral grammar, with an optional sign. Rejects what Rust's `f64` parser accepts
/// but JavaScript does not, such as `inf` and `nan`.
fn decimal_value(text: &str) -> f64 {
    let body = text
        .strip_prefix('+')
        .or_else(|| text.strip_prefix('-'))
        .unwrap_or(text);
    if body == "Infinity" {
        return if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    if !is_decimal_literal(body) {
        return f64::NAN;
    }
    text.parse::<f64>().unwrap_or(f64::NAN)
}

fn is_decimal_literal(body: &str) -> bool {
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(index) => (&body[..index], Some(&body[index + 1..])),
        None => (body, None),
    };
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok =
        (!int_part.is_empty() || !frac_part.is_empty()) && digits(int_part) && digits(frac_part);
    let exponent_ok = exponent.is_none_or(|exp| {
        let unsigned = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        !unsigned.is_empty() && digits(unsigned)
    });
    mantissa_ok && exponent_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_issues_match_zod() {
        assert_eq!(
            parse_expected_revision(None).unwrap_err(),
            "expectedRevision: Invalid input: expected number, received NaN"
        );
        assert_eq!(
            parse_expected_revision(Some("0.5")).unwrap_err(),
            "expectedRevision: Invalid input: expected int, received number"
        );
        assert_eq!(
            parse_expected_revision(Some("0")).unwrap_err(),
            "expectedRevision: Too small: expected number to be >=1"
        );
        assert_eq!(
            parse_expected_revision(Some("-1e20")).unwrap_err(),
            "expectedRevision: Too small: expected int to be >=-9007199254740991; expectedRevision: Too small: expected number to be >=1"
        );
        assert_eq!(
            parse_expected_revision(Some("1e20")).unwrap_err(),
            "expectedRevision: Too big: expected int to be <=9007199254740991"
        );
        assert_eq!(
            parse_expected_revision(Some(" \u{3000}0x1f\u{feff}")),
            Ok(31)
        );
        assert_eq!(parse_expected_revision(Some("5.")), Ok(5));
        assert_eq!(parse_expected_revision(Some("+.5e1")), Ok(5));
        assert!(parse_expected_revision(Some("inf")).is_err());
        assert!(parse_expected_revision(Some("NaN")).is_err());
    }
}
