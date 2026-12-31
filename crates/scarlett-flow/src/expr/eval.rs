use serde_json::{Number, Value};
use std::borrow::Cow;

pub(crate) fn resolve_name(ctx: &Value, name: &str) -> Value {
    if let Some(value) = ctx.get(name) {
        return owned_value(value);
    }
    match name {
        "input" => ctx.get("token").map(owned_value).unwrap_or(Value::Null),
        "token" => ctx.get("input").map(owned_value).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

pub(super) fn owned_value(value: &Value) -> Value {
    let mut result = Value::Null;
    let mut stack = vec![(value, &mut result)];
    while let Some((src, dest)) = stack.pop() {
        match src {
            Value::Number(n) => *dest = owned_number(n),
            Value::Array(items) => {
                *dest = Value::Array(vec![Value::Null; items.len()]);
                if let Value::Array(out) = dest {
                    stack.extend(items.iter().zip(out));
                }
            }
            Value::Object(fields) => {
                *dest = Value::Object(fields.keys().map(|k| (k.to_owned(), Value::Null)).collect());
                if let Value::Object(out) = dest {
                    stack.extend(fields.values().zip(out.values_mut()));
                }
            }
            _ => *dest = src.clone(),
        }
    }
    result
}

fn owned_number(number: &Number) -> Value {
    if let Some(value) = number.as_i64() {
        return Value::Number(value.into());
    }
    if let Some(value) = number.as_u64() {
        return Value::Number(value.into());
    }
    if let Ok(parsed) = number.to_string().parse::<Number>() {
        return Value::Number(parsed);
    }
    number
        .as_f64()
        .and_then(Number::from_f64)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

pub(crate) fn index_value(base: &Value, index: &Value) -> Result<Value, String> {
    match base {
        Value::Array(items) => {
            let i = index
                .as_u64()
                .ok_or_else(|| "array index must be a nonnegative integer".to_string())?;
            let i = usize::try_from(i).map_err(|_| "array index overflow".to_string())?;
            Ok(items.get(i).map(owned_value).unwrap_or(Value::Null))
        }
        Value::Object(map) => Ok(map
            .get(
                index
                    .as_str()
                    .ok_or_else(|| "object index must be text".to_string())?,
            )
            .map(owned_value)
            .unwrap_or(Value::Null)),
        _ => Ok(Value::Null),
    }
}

pub(crate) fn unary(op: &str, value: &Value) -> Result<Value, String> {
    match op {
        "!" => Ok(Value::Bool(!super::functions::truthy(value))),
        "not" => Ok(Value::Bool(!super::functions::truthy(value))),
        "-" => number_neg(value),
        "+" => number_value(value).map(|number| owned_number(number)),
        _ => Err(format!("unknown unary operator {op}")),
    }
}

pub(crate) fn numeric_compare(a: &Number, b: &Number) -> Option<std::cmp::Ordering> {
    match (integer_value(a), integer_value(b)) {
        (Some(x), Some(y)) => x.partial_cmp(&y),
        (Some(x), None) => b.as_f64().and_then(|y| integer_float_compare(x, y)),
        (None, Some(y)) => a
            .as_f64()
            .and_then(|x| integer_float_compare(y, x).map(|o| o.reverse())),
        (None, None) => a
            .as_f64()
            .and_then(|x| b.as_f64().and_then(|y| x.partial_cmp(&y))),
    }
}

fn integer_float_compare(integer: i128, float: f64) -> Option<std::cmp::Ordering> {
    if !float.is_finite() {
        return None;
    }
    let bits = float.to_bits();
    let negative = bits >> 63 != 0;
    let exponent = ((bits >> 52) & 0x7ff) as i32;
    let fraction = bits & ((1u64 << 52) - 1);
    if exponent == 0 && fraction == 0 {
        return integer.partial_cmp(&0);
    }
    let (mantissa, shift) = if exponent == 0 {
        (fraction as u128, -1074i32)
    } else {
        ((1u64 << 52 | fraction) as u128, exponent - 1023 - 52)
    };
    let sign = if negative { -1i8 } else { 1 };
    if shift >= 0 {
        let magnitude_bits =
            128usize.saturating_sub(mantissa.leading_zeros() as usize) + shift as usize;
        let integer_negative = integer < 0;
        if integer_negative != negative {
            return if integer_negative {
                Some(std::cmp::Ordering::Less)
            } else {
                Some(std::cmp::Ordering::Greater)
            };
        }
        let integer_mag = integer.unsigned_abs();
        let float_mag = mantissa.checked_shl(shift as u32).unwrap_or(u128::MAX);
        return if magnitude_bits > 127 {
            Some(if negative {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Less
            })
        } else {
            integer_mag
                .partial_cmp(&float_mag)
                .map(|o| if sign < 0 { o.reverse() } else { o })
        };
    }
    let fraction_bits = (-shift) as u32;
    let whole = mantissa >> fraction_bits.min(127);
    let remainder = if fraction_bits >= 128 {
        mantissa
    } else {
        mantissa & ((1u128 << fraction_bits) - 1)
    };
    let integer_negative = integer < 0;
    if integer_negative != negative {
        return if integer_negative {
            Some(std::cmp::Ordering::Less)
        } else {
            Some(std::cmp::Ordering::Greater)
        };
    }
    let magnitude = integer.unsigned_abs();
    let order = magnitude
        .partial_cmp(&whole)
        .unwrap_or(std::cmp::Ordering::Equal);
    let order = if order == std::cmp::Ordering::Equal && remainder != 0 {
        std::cmp::Ordering::Less
    } else {
        order
    };
    Some(if sign < 0 { order.reverse() } else { order })
}

fn number_value(v: &Value) -> Result<&Number, String> {
    match v {
        Value::Number(number) => Ok(number),
        _ => Err("expected number".to_string()),
    }
}

fn integer_value(n: &Number) -> Option<i128> {
    n.as_i64()
        .map(i128::from)
        .or_else(|| n.as_u64().map(i128::from))
}
fn integer_json(n: i128) -> Option<Value> {
    i64::try_from(n)
        .map(|v| Value::Number(v.into()))
        .ok()
        .or_else(|| u64::try_from(n).map(|v| Value::Number(v.into())).ok())
}

fn number_neg(v: &Value) -> Result<Value, String> {
    let n = number_value(v)?;
    if let Some(x) = integer_value(n) {
        return integer_json(
            x.checked_neg()
                .ok_or_else(|| "integer overflow".to_string())?,
        )
        .ok_or_else(|| "integer overflow".to_string());
    }
    let x = n.as_f64().ok_or_else(|| "invalid number".to_string())?;
    Number::from_f64(-x)
        .map(Value::Number)
        .ok_or_else(|| "invalid number".to_string())
}

const MAX_STRING_BYTES: usize = 256 * 1024;

fn serialized_string_len(text: &str) -> Option<usize> {
    text.bytes().try_fold(2usize, |size, byte| {
        let escaped = match byte {
            b'"' | 0x5c | 0x08 | 0x0c | 0x0a | 0x0d | 0x09 => 2,
            0x00..=0x1f => 6,
            _ => 1,
        };
        size.checked_add(escaped)
    })
}

fn joined(left: &str, right: &str) -> Result<Value, String> {
    let serialized_len = serialized_string_len(left)
        .and_then(|left_len| {
            serialized_string_len(right).and_then(|right_len| {
                left_len
                    .checked_add(right_len)
                    .and_then(|total| total.checked_sub(2))
            })
        })
        .ok_or_else(|| "string result exceeds byte limit".to_string())?;
    if serialized_len > MAX_STRING_BYTES {
        return Err("string result exceeds byte limit".into());
    }
    let capacity = left
        .len()
        .checked_add(right.len())
        .ok_or_else(|| "string result exceeds byte limit".to_string())?;
    let mut out = String::with_capacity(capacity);
    out.push_str(left);
    out.push_str(right);
    Ok(Value::String(out))
}

pub(crate) fn add(a: &Value, b: &Value) -> Result<Value, String> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return joined(x, y);
    }
    if a.is_string() || b.is_string() {
        return joined(&display(a), &display(b));
    }
    arithmetic("+", a, b)
}

fn display(value: &Value) -> Cow<'_, str> {
    match value {
        Value::Null => Cow::Borrowed(""),
        Value::String(text) => Cow::Borrowed(text),
        Value::Bool(flag) => Cow::Owned(flag.to_string()),
        Value::Number(number) => Cow::Owned(number.to_string()),
        Value::Array(_) | Value::Object(_) => Cow::Owned(value.to_string()),
    }
}

pub(crate) fn arithmetic(op: &str, a: &Value, b: &Value) -> Result<Value, String> {
    let na = number_value(a)?;
    let nb = number_value(b)?;
    let na_i64 = na.as_i64();
    let nb_i64 = nb.as_i64();
    if let (Some(x), Some(y)) = (na_i64, nb_i64) {
        let z = match op {
            "+" => x.checked_add(y),
            "-" => x.checked_sub(y),
            "*" => x.checked_mul(y),
            "/" => {
                if y == 0 {
                    return Err("division by zero".into());
                }
                x.checked_div(y)
            }
            "%" => {
                if y == 0 {
                    return Err("division by zero".into());
                }
                x.checked_rem(y)
            }
            _ => None,
        }
        .ok_or_else(|| "integer overflow".to_string())?;
        return Ok(Value::Number(z.into()));
    }
    let na_integer = na_i64
        .map(i128::from)
        .or_else(|| na.as_u64().map(i128::from));
    let nb_integer = nb_i64
        .map(i128::from)
        .or_else(|| nb.as_u64().map(i128::from));
    if let (Some(x), Some(y)) = (na_integer, nb_integer) {
        let z = match op {
            "+" => x.checked_add(y),
            "-" => x.checked_sub(y),
            "*" => x.checked_mul(y),
            "/" => {
                if y == 0 {
                    return Err("division by zero".into());
                }
                x.checked_div(y)
            }
            "%" => {
                if y == 0 {
                    return Err("division by zero".into());
                }
                x.checked_rem(y)
            }
            _ => None,
        }
        .ok_or_else(|| "integer overflow".to_string())?;
        return integer_json(z).ok_or_else(|| "integer overflow".to_string());
    }
    let x = na.as_f64().ok_or_else(|| "invalid number".to_string())?;
    let y = nb.as_f64().ok_or_else(|| "invalid number".to_string())?;
    if (op == "/" || op == "%") && y == 0.0 {
        return Err("division by zero".into());
    }
    let z = match op {
        "+" => x + y,
        "-" => x - y,
        "*" => x * y,
        "/" => x / y,
        "%" => x % y,
        _ => return Err("unknown arithmetic operator".into()),
    };
    Number::from_f64(z)
        .map(Value::Number)
        .ok_or_else(|| "invalid numeric result".into())
}

pub(crate) fn exact_equal(a: &Value, b: &Value) -> bool {
    let mut stack = vec![(a, b)];
    while let Some(pair) = stack.pop() {
        match pair {
            (Value::Null, Value::Null) => {}
            (Value::Bool(a), Value::Bool(b)) if a == b => {}
            (Value::String(a), Value::String(b)) if a == b => {}
            (Value::Number(a), Value::Number(b)) if exact_number_equal(a, b) => {}
            (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
                stack.extend(a.iter().zip(b))
            }
            (Value::Object(a), Value::Object(b)) if a.len() == b.len() => {
                for (key, value) in a {
                    let Some(other) = b.get(key) else {
                        return false;
                    };
                    stack.push((value, other));
                }
            }
            _ => return false,
        }
    }
    true
}

fn exact_number_equal(left: &Number, right: &Number) -> bool {
    let left_i64 = left.as_i64();
    let right_i64 = right.as_i64();
    match (left_i64, right_i64) {
        (Some(a), Some(b)) => return a == b,
        (Some(_), None) | (None, Some(_)) => return false,
        (None, None) => {}
    }
    let left_u64 = left.as_u64();
    let right_u64 = right.as_u64();
    match (left_u64, right_u64) {
        (Some(a), Some(b)) => return a == b,
        (Some(_), None) | (None, Some(_)) => return false,
        (None, None) => {}
    }
    match (left.as_f64(), right.as_f64()) {
        (Some(a), Some(b)) => a.to_bits() == b.to_bits(),
        _ => false,
    }
}
pub(crate) fn compare(op: &str, a: &Value, b: &Value) -> Result<Value, String> {
    let ordering = if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        x.partial_cmp(y)
    } else if a.is_number() && b.is_number() {
        a.as_number()
            .and_then(|x| b.as_number().and_then(|y| numeric_compare(x, y)))
    } else {
        return Err("comparison requires two numbers or two strings".into());
    };
    let ordering = ordering.ok_or_else(|| "invalid comparison".to_string())?;
    Ok(Value::Bool(match op {
        "<" => ordering.is_lt(),
        "<=" => ordering.is_le(),
        ">" => ordering.is_gt(),
        ">=" => ordering.is_ge(),
        _ => false,
    }))
}
