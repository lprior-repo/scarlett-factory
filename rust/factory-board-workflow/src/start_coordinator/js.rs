use serde_json::{Map, Value};

use super::hydration::ModelPick;
use super::ports::Failure;

static NULL: Value = Value::Null;

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

pub fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&NULL)
}

pub fn path<'a>(value: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter().fold(value, |at, key| get(at, key))
}

pub fn field(value: &Value, key: &str) -> Option<Value> {
    value.get(key).cloned()
}

pub fn nullish(value: &Value) -> bool {
    value.is_null()
}

pub fn object(pairs: Vec<(&str, Option<Value>)>) -> Value {
    let mut map = Map::new();
    for (key, value) in pairs {
        if let Some(value) = value {
            map.insert(key.to_string(), value);
        }
    }
    Value::Object(map)
}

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

pub fn not_a_function(value: &Value, callee: &str, method: &str, tail: &str) -> String {
    if value.is_null() {
        format!("Cannot read properties of null (reading '{method}')")
    } else {
        format!("{callee}.{method} is not a function{tail}")
    }
}

pub fn template(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_string(), to_js_string)
}

pub fn strict_eq(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (Some(Value::Object(_) | Value::Array(_)), _)
        | (_, Some(Value::Object(_) | Value::Array(_))) => false,
        _ => a == b,
    }
}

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

pub fn is_prototype_function(key: &str) -> bool {
    PROTOTYPE_FUNCTIONS.contains(&key)
}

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
