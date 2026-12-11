//! JavaScript value semantics needed to mirror the dist processors on arbitrary stored JSON.
//!
//! The dist reads stored records without validation, so a malformed item flows through
//! property access, template-literal coercion and `length` exactly as it does in JS.
//! `None` stands for `undefined`; `Value::Null` is `null`.

use serde_json::Value;

/// A JS `TypeError` raised by the dist code path (property read on null or undefined).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeError(pub &'static str);

/// The error every nullish property read raises.
pub const NULLISH_READ: TypeError = TypeError("Cannot read properties of nullish value");

/// Property read `value.key`. Throws on `null` and `undefined`, as JS does.
///
/// Only the keys the processors read are meaningful here; `length` goes through
/// [`length_prefixed`] and array elements are never addressed by these keys.
pub fn prop<'a>(value: Option<&'a Value>, key: &str) -> Result<Option<&'a Value>, TypeError> {
    match value {
        None | Some(Value::Null) => Err(NULLISH_READ),
        Some(Value::Object(map)) => Ok(map.get(key)),
        Some(_) => Ok(None),
    }
}

/// Optional-chaining read `value?.key`: a nullish base yields `undefined`, never a throw.
pub fn opt_prop<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => map.get(key),
        Some(_) => None,
    }
}

/// `${value.length}`: strings count UTF-16 units, arrays their items, anything else reads
/// its own `length` property (a stored object may carry one).
pub fn js_length(value: Option<&Value>) -> Result<String, TypeError> {
    Ok(match value {
        Some(Value::String(text)) => text.encode_utf16().count().to_string(),
        Some(Value::Array(items)) => items.len().to_string(),
        _ => to_js_string(prop(value, "length")?),
    })
}

/// `${value}` template-literal coercion, including the `Array.prototype.join` rules.
pub fn to_js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number_to_string(number.as_f64().unwrap_or(f64::NAN)),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => to_js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

/// `${value.length}:${value}`, the length-prefixed field both cache keys use.
pub fn length_prefixed(value: Option<&Value>) -> Result<String, TypeError> {
    Ok(format!("{}:{}", js_length(value)?, to_js_string(value)))
}

/// Truthiness as JS `Boolean(value)`.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// Strict equality `===` on stored JSON. Arrays and objects compare by reference in JS, and
/// two parsed JSON nodes are never the same reference, so they are never equal here.
pub fn strict_eq(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(Value::Array(_) | Value::Object(_)), _)
        | (_, Some(Value::Array(_) | Value::Object(_))) => false,
        (Some(Value::Number(a)), Some(Value::Number(b))) => a.as_f64() == b.as_f64(),
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// JS `Number.prototype.toString()` for finite values, shortest round-trip digits.
pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let sci = format!("{:e}", value.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let point = exp + 1;
    let k = digits.len() as i32;
    let body = if k <= point && point <= 21 {
        format!("{digits}{}", "0".repeat((point - k) as usize))
    } else if 0 < point && point <= 21 {
        format!(
            "{}.{}",
            &digits[..point as usize],
            &digits[point as usize..]
        )
    } else if -6 < point && point <= 0 {
        format!("0.{}{digits}", "0".repeat((-point) as usize))
    } else {
        let e = point - 1;
        let sign_e = if e < 0 { "-" } else { "+" };
        let frac = if k > 1 {
            format!(".{}", &digits[1..])
        } else {
            String::new()
        };
        format!("{}{frac}e{sign_e}{}", &digits[..1], e.abs())
    };
    format!("{sign}{body}")
}
