use serde_json::{Map, Number, Value};
use std::borrow::Cow;
use std::cmp::Ordering;

const MAX_STRING_BYTES: usize = 256 * 1024;
const MAX_STACK_NODES: usize = 1_048_576;
const MAX_STACK_STEPS: usize = 4_194_304;

macro_rules! invariant {
    ($condition:expr, $message:expr) => {
        assert!($condition, "{}", $message)
    };
}

fn number_representable(number: &Number) -> bool {
    if number.as_i64().is_some() {
        return true;
    }
    if number.as_u64().is_some() {
        return true;
    }
    number.as_f64().is_some()
}

fn require_number(number: &Number, message: &str) {
    invariant!(number_representable(number), message);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueKind {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

fn kind_of(value: &Value) -> ValueKind {
    match value {
        Value::Null => ValueKind::Null,
        Value::Bool(_) => ValueKind::Bool,
        Value::Number(_) => ValueKind::Number,
        Value::String(_) => ValueKind::String,
        Value::Array(_) => ValueKind::Array,
        Value::Object(_) => ValueKind::Object,
    }
}

fn assert_value_shape(value: &Value) {
    let kind = kind_of(value);
    if kind == ValueKind::Null {
        assert!(value.is_null());
    }
    if kind == ValueKind::Bool {
        assert!(value.is_boolean());
    }
    if kind == ValueKind::Number {
        assert!(value.is_number());
    }
    if kind == ValueKind::String {
        assert!(value.is_string());
    }
    if kind == ValueKind::Array {
        assert!(value.is_array());
    }
    if kind == ValueKind::Object {
        assert!(value.is_object());
    }
}

pub(crate) fn resolve_name(ctx: &Value, name: &str) -> Value {
    assert!(name.len() <= MAX_STRING_BYTES);
    let direct = ctx.get(name).map(owned_value);
    let resolved = match name {
        "input" => direct.or_else(|| ctx.get("token").map(owned_value)),
        "token" => direct.or_else(|| ctx.get("input").map(owned_value)),
        _other => direct,
    };
    let result = match resolved {
        Some(value) => value,
        None => Value::Null,
    };
    assert_value_shape(&result);
    result
}

pub(super) fn owned_value(value: &Value) -> Value {
    assert_value_shape(value);
    let mut result = Value::Null;
    let mut stack: Vec<(&Value, &mut Value)> = vec![(value, &mut result)];
    let mut steps = 0usize;
    while let Some((src, dest)) = stack.pop() {
        steps = steps.saturating_add(1);
        assert!(
            steps <= MAX_STACK_STEPS,
            "owned_value step budget exhausted"
        );
        assert!(
            stack.len() <= MAX_STACK_NODES,
            "owned_value stack budget exhausted"
        );
        assert_value_shape(src);
        match src {
            Value::Number(number) => *dest = owned_number(number),
            Value::Array(items) => {
                let slots: Vec<Value> = vec![Value::Null; items.len()];
                assert_eq!(slots.len(), items.len());
                *dest = Value::Array(slots);
                assert!(matches!(dest, Value::Array(_)));
                if let Value::Array(out) = dest {
                    assert_eq!(out.len(), items.len());
                    stack.extend(items.iter().zip(out));
                }
            }
            Value::Object(fields) => {
                let out_map: Map<String, Value> = fields
                    .keys()
                    .map(|key| (key.to_owned(), Value::Null))
                    .collect();
                assert_eq!(out_map.len(), fields.len());
                *dest = Value::Object(out_map);
                assert!(matches!(dest, Value::Object(_)));
                if let Value::Object(out) = dest {
                    assert_eq!(out.len(), fields.len());
                    stack.extend(fields.values().zip(out.values_mut()));
                }
            }
            Value::Null => *dest = Value::Null,
            Value::Bool(flag) => *dest = Value::Bool(*flag),
            Value::String(text) => *dest = Value::String(text.clone()),
        }
    }
    assert!(stack.is_empty());
    assert_value_shape(&result);
    result
}

fn owned_number(number: &Number) -> Value {
    let result = Value::Number(number.clone());
    assert!(result.is_number());
    assert_eq!(result.as_number(), Some(number));
    result
}

pub(crate) fn index_value(base: &Value, index: &Value) -> Result<Value, String> {
    assert_value_shape(base);
    assert_value_shape(index);
    let result = match base {
        Value::Array(items) => {
            let raw = index
                .as_u64()
                .ok_or_else(|| "array index must be a nonnegative integer".to_string())?;
            let position = usize::try_from(raw).map_err(|_| "array index overflow".to_string())?;
            assert!(usize::try_from(raw).is_ok());
            assert_eq!(usize::try_from(raw), Ok(position));
            Ok(match items.get(position) {
                Some(value) => owned_value(value),
                None => Value::Null,
            })
        }
        Value::Object(map) => {
            let key = index
                .as_str()
                .ok_or_else(|| "object index must be text".to_string())?;
            Ok(match map.get(key) {
                Some(value) => owned_value(value),
                None => Value::Null,
            })
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Ok(Value::Null),
    };
    if let Ok(value) = &result {
        assert_value_shape(value);
    }
    result
}

pub(crate) fn unary(op: &str, value: &Value) -> Result<Value, String> {
    assert_value_shape(value);
    let result = match op {
        "!" => Ok(Value::Bool(!super::functions::truthy(value))),
        "not" => Ok(Value::Bool(!super::functions::truthy(value))),
        "-" => number_neg(value),
        "+" => number_value(value).map(owned_number),
        other => {
            invariant!(
                !(other == "!" || other == "not" || other == "-" || other == "+"),
                "unreachable unary operator"
            );
            Err(format!("unknown unary operator {op}"))
        }
    };
    if let Ok(value) = &result {
        assert_value_shape(value);
    }
    result
}

pub(crate) fn numeric_compare(a: &Number, b: &Number) -> Option<Ordering> {
    require_number(a, "left number must be representable");
    require_number(b, "right number must be representable");
    let left = integer_value(a);
    let right = integer_value(b);
    let ordering = match (left, right) {
        (Some(x), Some(y)) => x.partial_cmp(&y),
        (Some(x), None) => b.as_f64().and_then(|y| integer_float_compare(x, y)),
        (None, Some(y)) => a
            .as_f64()
            .and_then(|x| integer_float_compare(y, x).map(Ordering::reverse)),
        (None, None) => a
            .as_f64()
            .and_then(|x| b.as_f64().and_then(|y| x.partial_cmp(&y))),
    };
    ordering
}

struct FloatParts {
    negative: bool,
    exponent: i32,
    fraction: u64,
}

fn float_parts(float: f64) -> Option<FloatParts> {
    assert!(
        float.is_finite(),
        "float must be finite before decomposition"
    );
    let bits = float.to_bits();
    let negative = bits >> 63 != 0;
    let exponent_raw = (bits >> 52) & 0x7ff;
    let exponent = match i32::try_from(exponent_raw) {
        Ok(value) => value,
        Err(_) => return None,
    };
    let fraction = bits & ((1u64 << 52) - 1);
    assert!(fraction < (1u64 << 52));
    Some(FloatParts {
        negative,
        exponent,
        fraction,
    })
}

fn float_mantissa(parts: &FloatParts) -> Option<(u128, i32)> {
    if parts.exponent == 0 {
        assert!(parts.fraction < (1u64 << 52));
        return Some((u128::from(parts.fraction), -1074i32));
    }
    assert!(parts.exponent >= 1);
    let shift = parts.exponent.checked_sub(1075)?;
    Some((u128::from((1u64 << 52) | parts.fraction), shift))
}

fn integer_float_compare(integer: i128, float: f64) -> Option<Ordering> {
    if !float.is_finite() {
        return None;
    }
    assert!(float.is_finite());
    let parts = float_parts(float)?;
    if parts.exponent == 0 && parts.fraction == 0 {
        return integer.partial_cmp(&0);
    }
    let (mantissa, shift) = float_mantissa(&parts)?;
    assert!(mantissa > 0);
    if shift >= 0 {
        return integer_vs_large_float(integer, parts.negative, mantissa, shift);
    }
    integer_vs_small_float(integer, parts.negative, mantissa, shift)
}

fn integer_vs_large_float(
    integer: i128,
    negative: bool,
    mantissa: u128,
    shift: i32,
) -> Option<Ordering> {
    let shift_u32 = match u32::try_from(shift) {
        Ok(value) => value,
        Err(_) => return None,
    };
    let shift_usize = match usize::try_from(shift_u32) {
        Ok(value) => value,
        Err(_) => return None,
    };
    let leading = match usize::try_from(mantissa.leading_zeros()) {
        Ok(value) => value,
        Err(_) => return None,
    };
    let magnitude_bits = 128usize.saturating_sub(leading).checked_add(shift_usize)?;
    assert!(magnitude_bits >= shift_usize);
    let integer_negative = integer < 0;
    if integer_negative != negative {
        return if integer_negative {
            Some(Ordering::Less)
        } else {
            Some(Ordering::Greater)
        };
    }
    assert_eq!(integer_negative, negative);
    let integer_magnitude = integer.unsigned_abs();
    if magnitude_bits > 127 {
        return Some(if negative {
            Ordering::Greater
        } else {
            Ordering::Less
        });
    }
    assert!(magnitude_bits <= 127);
    let float_magnitude = mantissa.checked_shl(shift_u32)?;
    let ordering = integer_magnitude.cmp(&float_magnitude);
    Some(if negative {
        ordering.reverse()
    } else {
        ordering
    })
}

fn integer_vs_small_float(
    integer: i128,
    negative: bool,
    mantissa: u128,
    shift: i32,
) -> Option<Ordering> {
    assert!(shift < 0);
    let magnitude = match shift.checked_neg() {
        Some(value) => value,
        None => return None,
    };
    assert!(magnitude > 0);
    let fraction_bits = match u32::try_from(magnitude) {
        Ok(value) => value,
        Err(_) => return None,
    };
    assert!(fraction_bits >= 1);
    let whole = mantissa >> fraction_bits.min(127);
    let remainder = if fraction_bits >= 128 {
        mantissa
    } else {
        assert!(fraction_bits < 128);
        mantissa & ((1u128 << fraction_bits) - 1)
    };
    let integer_negative = integer < 0;
    if integer_negative != negative {
        return if integer_negative {
            Some(Ordering::Less)
        } else {
            Some(Ordering::Greater)
        };
    }
    assert_eq!(integer_negative, negative);
    let integer_magnitude = integer.unsigned_abs();
    let mut ordering = integer_magnitude.cmp(&whole);
    if ordering == Ordering::Equal && remainder != 0 {
        ordering = Ordering::Less;
    }
    invariant!(
        !(ordering == Ordering::Equal && remainder != 0),
        "equal ordering with nonzero remainder"
    );
    Some(if negative {
        ordering.reverse()
    } else {
        ordering
    })
}

fn number_value(v: &Value) -> Result<&Number, String> {
    assert_value_shape(v);
    match v {
        Value::Number(number) => Ok(number),
        Value::Null | Value::Bool(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            Err("expected number".to_string())
        }
    }
}

fn integer_value(n: &Number) -> Option<i128> {
    require_number(n, "number must be representable");
    let value = n
        .as_i64()
        .map(i128::from)
        .or_else(|| n.as_u64().map(i128::from));
    value
}

fn integer_json(n: i128) -> Option<Value> {
    let as_i64 = match i64::try_from(n) {
        Ok(v) => Some(Value::Number(v.into())),
        Err(_) => None,
    };
    let as_u64 = match u64::try_from(n) {
        Ok(v) => Some(Value::Number(v.into())),
        Err(_) => None,
    };
    let value = as_i64.or(as_u64);
    if let Some(found) = &value {
        assert_value_shape(found);
    }
    value
}

fn number_neg(v: &Value) -> Result<Value, String> {
    assert_value_shape(v);
    let n = number_value(v)?;
    if let Some(x) = integer_value(n) {
        let negated = x
            .checked_neg()
            .ok_or_else(|| "integer overflow".to_string())?;
        assert!(x != i128::MIN, "only i128::MIN overflows on negation");
        return integer_json(negated).ok_or_else(|| "integer overflow".to_string());
    }
    let x = n.as_f64().ok_or_else(|| "invalid number".to_string())?;
    assert!(x.is_finite());
    Number::from_f64(-x)
        .map(Value::Number)
        .ok_or_else(|| "invalid number".to_string())
}

fn serialized_string_len(text: &str) -> Option<usize> {
    let total = text.bytes().try_fold(2usize, |size, byte| {
        let escaped = match byte {
            b'"' | 0x5c | 0x08 | 0x0c | 0x0a | 0x0d | 0x09 => 2usize,
            0x00..=0x1f => 6usize,
            other => {
                assert!(other > 0x1f);
                1usize
            }
        };
        size.checked_add(escaped)
    })?;
    assert!(total >= 2);
    assert!(total >= text.len());
    Some(total)
}

fn joined(left: &str, right: &str) -> Result<Value, String> {
    let left_len = serialized_string_len(left)
        .ok_or_else(|| "string result exceeds byte limit".to_string())?;
    let right_len = serialized_string_len(right)
        .ok_or_else(|| "string result exceeds byte limit".to_string())?;
    let serialized_len = left_len
        .checked_add(right_len)
        .and_then(|total| total.checked_sub(2))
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
    assert_eq!(out.len(), capacity);
    assert_eq!(out, format!("{left}{right}"));
    Ok(Value::String(out))
}

pub(crate) fn add(a: &Value, b: &Value) -> Result<Value, String> {
    assert_value_shape(a);
    assert_value_shape(b);
    let result = if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        joined(x, y)
    } else if a.is_string() || b.is_string() {
        joined(&display(a), &display(b))
    } else {
        assert!(!a.is_string());
        assert!(!b.is_string());
        arithmetic("+", a, b)
    };
    if let Ok(value) = &result {
        assert_value_shape(value);
    }
    result
}

fn display(value: &Value) -> Cow<'_, str> {
    assert_value_shape(value);
    let shown: Cow<'_, str> = match value {
        Value::Null => Cow::Borrowed(""),
        Value::String(text) => Cow::Borrowed(text),
        Value::Bool(flag) => Cow::Owned(flag.to_string()),
        Value::Number(number) => Cow::Owned(number.to_string()),
        Value::Array(_) | Value::Object(_) => Cow::Owned(value.to_string()),
    };
    shown
}

pub(crate) fn arithmetic(op: &str, a: &Value, b: &Value) -> Result<Value, String> {
    invariant!(
        op == "+" || op == "-" || op == "*" || op == "/" || op == "%",
        "unknown arithmetic operator"
    );
    assert_value_shape(a);
    assert_value_shape(b);
    let na = number_value(a)?;
    let nb = number_value(b)?;
    let result = if let (Some(x), Some(y)) = (na.as_i64(), nb.as_i64()) {
        i64_arithmetic(op, x, y)
    } else if let (Some(x), Some(y)) = (integer_value(na), integer_value(nb)) {
        i128_arithmetic(op, x, y)
    } else {
        float_arithmetic(op, na, nb)
    };
    if let Ok(value) = &result {
        assert_value_shape(value);
    }
    result
}

fn i64_arithmetic(op: &str, x: i64, y: i64) -> Result<Value, String> {
    invariant!(
        op == "+" || op == "-" || op == "*" || op == "/" || op == "%",
        "unknown arithmetic operator"
    );
    let z = match op {
        "+" => x.checked_add(y),
        "-" => x.checked_sub(y),
        "*" => x.checked_mul(y),
        "/" => {
            if y == 0 {
                return Err("division by zero".into());
            }
            assert!(y != 0);
            x.checked_div(y)
        }
        "%" => {
            if y == 0 {
                return Err("division by zero".into());
            }
            assert!(y != 0);
            x.checked_rem(y)
        }
        other => {
            invariant!(
                !(other == "+" || other == "-" || other == "*" || other == "/" || other == "%"),
                "unreachable arithmetic operator"
            );
            None
        }
    }
    .ok_or_else(|| "integer overflow".to_string())?;
    Ok(Value::Number(z.into()))
}

fn i128_arithmetic(op: &str, x: i128, y: i128) -> Result<Value, String> {
    invariant!(
        op == "+" || op == "-" || op == "*" || op == "/" || op == "%",
        "unknown arithmetic operator"
    );
    let z = match op {
        "+" => x.checked_add(y),
        "-" => x.checked_sub(y),
        "*" => x.checked_mul(y),
        "/" => {
            if y == 0 {
                return Err("division by zero".into());
            }
            assert!(y != 0);
            x.checked_div(y)
        }
        "%" => {
            if y == 0 {
                return Err("division by zero".into());
            }
            assert!(y != 0);
            x.checked_rem(y)
        }
        other => {
            invariant!(
                !(other == "+" || other == "-" || other == "*" || other == "/" || other == "%"),
                "unreachable arithmetic operator"
            );
            None
        }
    }
    .ok_or_else(|| "integer overflow".to_string())?;
    integer_json(z).ok_or_else(|| "integer overflow".to_string())
}

fn float_arithmetic(op: &str, a: &Number, b: &Number) -> Result<Value, String> {
    invariant!(
        op == "+" || op == "-" || op == "*" || op == "/" || op == "%",
        "unknown arithmetic operator"
    );
    let x = a.as_f64().ok_or_else(|| "invalid number".to_string())?;
    let y = b.as_f64().ok_or_else(|| "invalid number".to_string())?;
    assert!(x.is_finite());
    assert!(y.is_finite());
    if (op == "/" || op == "%") && y == 0.0 {
        return Err("division by zero".into());
    }
    let z = match op {
        "+" => x + y,
        "-" => x - y,
        "*" => x * y,
        "/" => x / y,
        "%" => x % y,
        other => {
            invariant!(
                !(other == "+" || other == "-" || other == "*" || other == "/" || other == "%"),
                "unreachable arithmetic operator"
            );
            return Err("unknown arithmetic operator".into());
        }
    };
    if !z.is_finite() {
        return Err("invalid numeric result".into());
    }
    Number::from_f64(z)
        .map(Value::Number)
        .ok_or_else(|| "invalid numeric result".into())
}

pub(crate) fn exact_equal(a: &Value, b: &Value) -> bool {
    assert_value_shape(a);
    assert_value_shape(b);
    let mut stack: Vec<(&Value, &Value)> = vec![(a, b)];
    let mut steps = 0usize;
    while let Some((left, right)) = stack.pop() {
        steps = steps.saturating_add(1);
        assert!(
            steps <= MAX_STACK_STEPS,
            "exact_equal step budget exhausted"
        );
        assert!(
            stack.len() <= MAX_STACK_NODES,
            "exact_equal stack budget exhausted"
        );
        if !exact_step(left, right, &mut stack) {
            return false;
        }
        assert!(stack.len() <= MAX_STACK_NODES);
    }
    assert!(stack.is_empty());
    true
}

fn exact_leaf_equal(kind: ValueKind, left: &Value, right: &Value) -> bool {
    match kind {
        ValueKind::Null => true,
        ValueKind::Bool => {
            let Value::Bool(x) = left else {
                return false;
            };
            let Value::Bool(y) = right else {
                return false;
            };
            x == y
        }
        ValueKind::Number => {
            let Value::Number(x) = left else {
                return false;
            };
            let Value::Number(y) = right else {
                return false;
            };
            exact_number_equal(x, y)
        }
        ValueKind::String => {
            let Value::String(x) = left else {
                return false;
            };
            let Value::String(y) = right else {
                return false;
            };
            x == y
        }
        ValueKind::Array | ValueKind::Object => false,
    }
}

fn exact_children<'a>(
    kind: ValueKind,
    left: &'a Value,
    right: &'a Value,
    stack: &mut Vec<(&'a Value, &'a Value)>,
) -> bool {
    match kind {
        ValueKind::Array => {
            let Value::Array(x) = left else {
                return false;
            };
            let Value::Array(y) = right else {
                return false;
            };
            if x.len() != y.len() {
                return false;
            }
            assert_eq!(x.len(), y.len());
            for (item_left, item_right) in x.iter().zip(y.iter()) {
                stack.push((item_left, item_right));
            }
            true
        }
        ValueKind::Object => {
            let Value::Object(x) = left else {
                return false;
            };
            let Value::Object(y) = right else {
                return false;
            };
            if x.len() != y.len() {
                return false;
            }
            assert_eq!(x.len(), y.len());
            for (key, value) in x {
                let Some(other) = y.get(key) else {
                    return false;
                };
                stack.push((value, other));
            }
            true
        }
        _ => true,
    }
}

fn exact_step<'a>(
    left: &'a Value,
    right: &'a Value,
    stack: &mut Vec<(&'a Value, &'a Value)>,
) -> bool {
    let left_kind = kind_of(left);
    let right_kind = kind_of(right);
    if left_kind != right_kind {
        return false;
    }
    assert_eq!(left_kind, right_kind);
    match left_kind {
        ValueKind::Array | ValueKind::Object => exact_children(left_kind, left, right, stack),
        _ => exact_leaf_equal(left_kind, left, right),
    }
}

fn exact_number_equal(left: &Number, right: &Number) -> bool {
    require_number(left, "left number must be representable");
    require_number(right, "right number must be representable");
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
        (Some(_), None) | (None, Some(_)) | (None, None) => false,
    }
}

fn compare_ordering(a: &Value, b: &Value) -> Option<Option<Ordering>> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        Some(x.partial_cmp(y))
    } else if a.is_number() && b.is_number() {
        Some(
            a.as_number()
                .and_then(|x| b.as_number().and_then(|y| numeric_compare(x, y))),
        )
    } else {
        None
    }
}

pub(crate) fn compare(op: &str, a: &Value, b: &Value) -> Result<Value, String> {
    invariant!(
        op == "<" || op == "<=" || op == ">" || op == ">=",
        "unknown comparison operator"
    );
    assert_value_shape(a);
    assert_value_shape(b);
    let Some(ordering) = compare_ordering(a, b) else {
        invariant!(
            !(a.is_string() && b.is_string()),
            "string comparison reached fallback"
        );
        invariant!(
            !(a.is_number() && b.is_number()),
            "number comparison reached fallback"
        );
        return Err("comparison requires two numbers or two strings".into());
    };
    let ordering = ordering.ok_or_else(|| "invalid comparison".to_string())?;
    let flag = match op {
        "<" => ordering.is_lt(),
        "<=" => ordering.is_le(),
        ">" => ordering.is_gt(),
        ">=" => ordering.is_ge(),
        other => {
            invariant!(
                !(other == "<" || other == "<=" || other == ">" || other == ">="),
                "unreachable comparison operator"
            );
            false
        }
    };
    Ok(Value::Bool(flag))
}
