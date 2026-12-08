//! The few JavaScript value semantics the start coordinator leans on:
//! truthiness, `undefined` (an absent key) versus `null`, and string coercion.

use serde_json::{Map, Value};

use super::hydration::ModelPick;
use super::ports::Failure;

static NULL: Value = Value::Null;

/// JavaScript truthiness of a JSON value.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `value.key`, with an absent key reading as `null` (both are nullish).
pub fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&NULL)
}

/// `value.a.b.c` through optional chaining: any missing step reads as `null`.
pub fn path<'a>(value: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter().fold(value, |at, key| get(at, key))
}

/// The key as an own property, cloned: `None` when the key is absent
/// (`undefined`), `Some(Null)` when it is explicitly `null`.
pub fn field(value: &Value, key: &str) -> Option<Value> {
    value.get(key).cloned()
}

/// `null` and an absent key are both nullish (`??` falls through them).
pub fn nullish(value: &Value) -> bool {
    value.is_null()
}

/// The string inside a string value, `""` for anything else.
pub fn str_of(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

/// An object literal: `None` entries are `undefined` and drop out, as they do in `JSON.stringify`.
pub fn object(pairs: Vec<(&str, Option<Value>)>) -> Value {
    let mut map = Map::new();
    for (key, value) in pairs {
        if let Some(value) = value {
            map.insert(key.to_string(), value);
        }
    }
    Value::Object(map)
}

/// JavaScript `String(value)` for the JSON shapes that reach it.
pub fn to_js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                if item.is_null() {
                    String::new()
                } else {
                    to_js_string(item)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
        Value::Number(n) => n.as_f64().map_or_else(|| n.to_string(), number_string),
        other => other.to_string(),
    }
}

/// JavaScript `Number::toString` for a finite number.
fn number_string(x: f64) -> String {
    if x == 0.0 {
        return "0".to_string();
    }
    let sign = if x < 0.0 { "-" } else { "" };
    let sci = format!("{:e}", x.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = i32::try_from(digits.len()).unwrap_or(0);
    let n = exp.parse::<i32>().unwrap_or(0) + 1;
    let body = if k <= n && n <= 21 {
        format!(
            "{digits}{}",
            "0".repeat(usize::try_from(n - k).unwrap_or(0))
        )
    } else if 0 < n && n <= 21 {
        let at = usize::try_from(n).unwrap_or(0);
        let (whole, fraction) = digits.split_at_checked(at).unwrap_or((&digits, ""));
        format!("{whole}.{fraction}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat(usize::try_from(-n).unwrap_or(0)))
    } else {
        let e = n - 1;
        let sign_e = if e < 0 { "-" } else { "+" };
        let (head, tail) = digits.split_at_checked(1).unwrap_or((&digits, ""));
        let dot = if tail.is_empty() { "" } else { "." };
        format!("{head}{dot}{tail}e{sign_e}{}", e.abs())
    };
    format!("{sign}{body}")
}

/// V8's message for calling `method` on `value`, the callee written `callee` in
/// the source and followed by `tail` (what the call's context adds).
pub fn not_a_function(value: &Value, callee: &str, method: &str, tail: &str) -> String {
    if value.is_null() {
        format!("Cannot read properties of null (reading '{method}')")
    } else {
        format!("{callee}.{method} is not a function{tail}")
    }
}

/// A template literal's text for a value that may be `undefined` (`None`).
pub fn template(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_string(), to_js_string)
}

/// JavaScript `===` between values read from two different objects: an object
/// or an array is only ever identical to itself, so two reads never are.
pub fn strict_eq(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (Some(Value::Object(_) | Value::Array(_)), _)
        | (_, Some(Value::Object(_) | Value::Array(_))) => false,
        _ => a == b,
    }
}

/// `target.key` where `target` may be `undefined` (`None`) or `null`: V8's
/// `TypeError` for those, else the property (`None` is `undefined`).
pub fn read<'a>(target: Option<&'a Value>, key: &str) -> Result<Option<&'a Value>, Failure> {
    match target {
        None => Err(Failure::type_error(format!(
            "Cannot read properties of undefined (reading '{key}')"
        ))),
        Some(Value::Null) => Err(Failure::type_error(format!(
            "Cannot read properties of null (reading '{key}')"
        ))),
        Some(value) => Ok(value.get(key)),
    }
}

/// The `Object.prototype` members an own-property lookup falls through to: a
/// function (truthy, and `null` in a journal) or the prototype object itself.
const PROTOTYPE_FUNCTIONS: [&str; 11] = [
    "constructor",
    "toString",
    "toLocaleString",
    "valueOf",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
];

/// Whether `Object.prototype` has a function member of this name.
pub fn is_prototype_function(key: &str) -> bool {
    PROTOTYPE_FUNCTIONS.contains(&key)
}

/// `models[role] ?? <next>`: the own non-nullish value, else an inherited
/// `Object.prototype` member (an own `null` does not fall through to one).
pub fn lookup(models: &Map<String, Value>, role: &str) -> Option<ModelPick> {
    match models.get(role) {
        Some(value) if value.is_null() => None,
        Some(value) => Some(ModelPick::of(value.clone())),
        None if is_prototype_function(role) => Some(ModelPick {
            value: Value::Null,
            truthy: true,
        }),
        None if role == "__proto__" => Some(ModelPick {
            value: Value::Object(Map::new()),
            truthy: true,
        }),
        None => None,
    }
}

/// `value.length` of an array, a string (UTF-16 units), or an object.
pub fn length_of(value: Option<&Value>) -> Result<Option<Value>, Failure> {
    let length = |n: usize| Some(Value::from(u64::try_from(n).unwrap_or(0)));
    match read(value, "length")? {
        None => Ok(match value {
            Some(Value::Array(items)) => length(items.len()),
            Some(Value::String(text)) => length(text.encode_utf16().count()),
            _ => None,
        }),
        found => Ok(found.cloned()),
    }
}
