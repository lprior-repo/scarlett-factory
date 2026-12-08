//! The JavaScript value semantics of `swapBufferedToActive` (`@mastra/pg` `dist/index.js:16016-16125`).
//! A stored chunk's `messageTokens`, `tokenCount` and `observations` are JSON values that the dist
//! adds with `+`, compares with `>=`, `>` and `<`, rounds with `Math.round` and joins with
//! `Array.prototype.join`. These helpers apply those operations to the same values.

use std::borrow::Cow;
use std::cmp::Ordering;

use serde_json::Value;

use crate::om_lifecycle::is_js_whitespace;

/// A JavaScript primitive as a stored JSON value reads in the dist. `Undefined` is an absent key;
/// an array or object is the string that `ToPrimitive` gives it.
#[derive(Clone, Debug)]
pub(crate) enum Prim<'a> {
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(Cow<'a, str>),
}

impl<'a> Prim<'a> {
    /// The value of a key; `None` is an absent key.
    pub(crate) fn from_json(value: Option<&'a Value>) -> Self {
        match value {
            None => Self::Undefined,
            Some(Value::Null) => Self::Null,
            Some(Value::Bool(flag)) => Self::Bool(*flag),
            Some(Value::Number(number)) => Self::Num(number.as_f64().unwrap_or(f64::NAN)),
            Some(Value::String(text)) => Self::Str(Cow::Borrowed(text.as_str())),
            Some(Value::Array(items)) => Self::Str(Cow::Owned(array_join(items))),
            Some(Value::Object(_)) => Self::Str(Cow::Borrowed("[object Object]")),
        }
    }

    /// `ToNumber`.
    pub(crate) fn to_number(&self) -> f64 {
        match self {
            Self::Undefined => f64::NAN,
            Self::Null => 0.0,
            Self::Bool(flag) => f64::from(u8::from(*flag)),
            Self::Num(number) => *number,
            Self::Str(text) => string_to_number(text),
        }
    }

    /// `ToString` as the `+` operator uses it.
    fn concat_text(&self) -> Cow<'_, str> {
        match self {
            Self::Undefined => Cow::Borrowed("undefined"),
            Self::Null => Cow::Borrowed("null"),
            Self::Bool(flag) => Cow::Borrowed(if *flag { "true" } else { "false" }),
            Self::Num(number) => Cow::Owned(number_to_string(*number)),
            Self::Str(text) => Cow::Borrowed(text.as_ref()),
        }
    }
}

/// The `+` operator on two primitives: a string on either side concatenates, otherwise both sides
/// are converted with `ToNumber` and added.
pub(crate) fn add(left: &Prim<'_>, right: &Prim<'_>) -> Prim<'static> {
    if matches!(left, Prim::Str(_)) || matches!(right, Prim::Str(_)) {
        let mut text = left.concat_text().into_owned();
        text.push_str(&right.concat_text());
        Prim::Str(Cow::Owned(text))
    } else {
        Prim::Num(left.to_number() + right.to_number())
    }
}

/// `Math.round(values.reduce((sum, value) => sum + value, 0))`.
pub(crate) fn js_sum_round<'a>(values: impl Iterator<Item = &'a Prim<'a>>) -> f64 {
    js_round(
        values
            .fold(Prim::Num(0.0), |sum, value| add(&sum, value))
            .to_number(),
    )
}

/// The ordering of `left` and `right` under the relational operators: two strings compare by
/// UTF-16 code unit, anything else by `ToNumber`. `None` when a NaN is involved, where `<`, `>`,
/// `<=` and `>=` are all false.
pub(crate) fn compare(left: &Prim<'_>, right: &Prim<'_>) -> Option<Ordering> {
    match (left, right) {
        (Prim::Str(a), Prim::Str(b)) => Some(a.encode_utf16().cmp(b.encode_utf16())),
        _ => left.to_number().partial_cmp(&right.to_number()),
    }
}

/// `Math.round`: the integer nearest to `value`, with a tie going toward +Infinity. A negative
/// value that rounds to zero is `-0`, as in JS.
pub(crate) fn js_round(value: f64) -> f64 {
    let floor = value.floor();
    let rounded = if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    };
    if rounded == 0.0 && value < 0.0 {
        -0.0
    } else {
        rounded
    }
}

/// `Array.prototype.join` element: `null` and `undefined` are empty, anything else is `ToString`.
pub(crate) fn join_text(value: Option<&Value>) -> Cow<'_, str> {
    match value {
        None | Some(Value::Null) => Cow::Borrowed(""),
        Some(other) => value_text(other),
    }
}

/// `Array.prototype.join(",")`, which is how an array becomes a string.
fn array_join(items: &[Value]) -> String {
    let mut text = String::new();
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            text.push(',');
        }
        text.push_str(&join_text(Some(item)));
    }
    text
}

/// `ToString` of a JSON value.
fn value_text(value: &Value) -> Cow<'_, str> {
    match value {
        Value::Null => Cow::Borrowed("null"),
        Value::Bool(flag) => Cow::Borrowed(if *flag { "true" } else { "false" }),
        Value::Number(number) => Cow::Owned(number_to_string(number.as_f64().unwrap_or(f64::NAN))),
        Value::String(text) => Cow::Borrowed(text.as_str()),
        Value::Array(items) => Cow::Owned(array_join(items)),
        Value::Object(_) => Cow::Borrowed("[object Object]"),
    }
}

/// `Number::toString` in base 10: the shortest digits that read back to the same number, in plain
/// notation from 1e-7 up to 1e21 and in exponent notation beyond that.
pub(crate) fn number_to_string(value: f64) -> String {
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
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    // `n` in the specification: the position of the decimal point relative to the digits.
    let point = exponent.parse::<i32>().unwrap_or(0) + 1;
    let count = digits.len() as i32;
    let body = if count <= point && point <= 21 {
        format!("{digits}{}", "0".repeat((point - count) as usize))
    } else if 0 < point && point <= 21 {
        let (whole, fraction) = digits.split_at(point as usize);
        format!("{whole}.{fraction}")
    } else if -6 < point && point <= 0 {
        format!("0.{}{digits}", "0".repeat((-point) as usize))
    } else {
        let exp = point - 1;
        let exp_sign = if exp < 0 { '-' } else { '+' };
        let (lead, rest) = digits.split_at(1);
        if rest.is_empty() {
            format!("{lead}e{exp_sign}{}", exp.abs())
        } else {
            format!("{lead}.{rest}e{exp_sign}{}", exp.abs())
        }
    };
    format!("{sign}{body}")
}

/// `StringToNumber`: surrounding JS whitespace is ignored, an empty string is 0, a `0x`, `0o` or
/// `0b` integer, a signed decimal literal or `Infinity` is its value, and anything else is NaN.
fn string_to_number(text: &str) -> f64 {
    let trimmed = text.trim_matches(is_js_whitespace);
    if trimmed.is_empty() {
        return 0.0;
    }
    let radix = match trimmed.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => 0,
    };
    if radix == 0 {
        return signed_decimal(trimmed).unwrap_or(f64::NAN);
    }
    let digits = &trimmed[2..];
    if digits.is_empty() {
        return f64::NAN;
    }
    digits
        .chars()
        .try_fold(0.0_f64, |value, digit| {
            digit
                .to_digit(radix)
                .map(|d| value * f64::from(radix) + f64::from(d))
        })
        .unwrap_or(f64::NAN)
}

/// An optionally signed decimal literal, or `Infinity`.
fn signed_decimal(text: &str) -> Option<f64> {
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let magnitude = decimal_magnitude(unsigned)?;
    Some(if negative { -magnitude } else { magnitude })
}

/// An unsigned decimal literal (digits with an optional point and exponent) or `Infinity`.
fn decimal_magnitude(text: &str) -> Option<f64> {
    if text == "Infinity" {
        return Some(f64::INFINITY);
    }
    let bytes = text.as_bytes();
    let mut index = 0;
    let whole = skip_digits(bytes, &mut index);
    let fraction = if bytes.get(index) == Some(&b'.') {
        index += 1;
        skip_digits(bytes, &mut index)
    } else {
        0
    };
    if whole + fraction == 0 {
        return None;
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+' | b'-')) {
            index += 1;
        }
        if skip_digits(bytes, &mut index) == 0 {
            return None;
        }
    }
    if index != bytes.len() {
        return None;
    }
    text.parse().ok()
}

fn skip_digits(bytes: &[u8], index: &mut usize) -> usize {
    let start = *index;
    while bytes.get(*index).is_some_and(u8::is_ascii_digit) {
        *index += 1;
    }
    *index - start
}
