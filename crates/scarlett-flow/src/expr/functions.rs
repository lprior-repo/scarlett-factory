use super::eval::owned_value as duplicate_value;
use regex::Regex;
use serde_json::Value;

const MAX_OUTPUT_ITEMS: usize = 16_384;
const MAX_OUTPUT_BYTES: usize = 256 * 1024;

pub(crate) fn arity(name: &str) -> Option<(usize, usize)> {
    match name {
        "always" | "never" | "success" | "partial_success" | "full_success" | "failure"
        | "skipped" | "cancelled" | "timed_out" => Some((0, 0)),
        "not" | "len" | "to_string" | "normalize_label" | "trim" | "upper" | "lower" => {
            Some((1, 1))
        }
        "split" | "sort_by_key" | "pluck" => Some((2, 2)),
        "default" | "get" | "contains" | "index_of" | "matches" | "starts_with" | "ends_with" => {
            Some((2, 2))
        }
        "concat" => Some((2, 2)),
        _ => None,
    }
}

pub(crate) fn call(
    name: &str,
    args: &[Value],
    resolve: &impl Fn(&str) -> Value,
) -> Result<Value, String> {
    let (min, max) = arity(name).ok_or_else(|| format!("unknown function: {name}"))?;
    if args.len() < min || args.len() > max {
        return Err(format!("function {name} expects {min}..{max} arguments"));
    }
    let value = match name {
        "always" => Value::Bool(true),
        "never" => Value::Bool(false),
        "success" => status(args, resolve, &["success", "partial_success"]),
        "partial_success" => status(args, resolve, &["partial_success"]),
        "full_success" => status(args, resolve, &["success"]),
        "failure" => status(args, resolve, &["failure"]),
        "skipped" => status(args, resolve, &["skipped"]),
        "cancelled" => status(args, resolve, &["cancelled"]),
        "timed_out" => status(args, resolve, &["timed_out"]),
        "not" => Value::Bool(!truthy(arg(args, 0)?)),
        "len" => Value::Number(serde_json::Number::from(length(arg(args, 0)?)?)),
        "to_string" => Value::String(stringify(arg(args, 0)?)?),
        "normalize_label" => Value::String(normalize(arg(args, 0)?)?),
        "trim" => Value::String(trim(arg(args, 0)?)?),
        "upper" => Value::String(case_map(arg(args, 0)?, "upper value", true)?),
        "lower" => Value::String(case_map(arg(args, 0)?, "lower value", false)?),
        "default" => {
            if is_missing(arg(args, 0)?) {
                duplicate_value(arg(args, 1)?)
            } else {
                duplicate_value(arg(args, 0)?)
            }
        }
        "get" => get(arg(args, 0)?, arg(args, 1)?)?,
        "contains" => Value::Bool(contains(arg(args, 0)?, arg(args, 1)?)?),
        "index_of" => {
            let index = index_of(arg(args, 0)?, arg(args, 1)?)?;
            match index {
                Some(i) => Value::Number(serde_json::Number::from(i)),
                None => Value::Null,
            }
        }
        "starts_with" => {
            let text = as_str(arg(args, 0)?, "starts_with text")?;
            let prefix = as_str(arg(args, 1)?, "starts_with prefix")?;
            Value::Bool(text.starts_with(prefix))
        }
        "ends_with" => {
            let text = as_str(arg(args, 0)?, "ends_with text")?;
            let suffix = as_str(arg(args, 1)?, "ends_with suffix")?;
            Value::Bool(text.ends_with(suffix))
        }
        "matches" => {
            let text = as_str(arg(args, 0)?, "matches text")?;
            let pattern = as_str(arg(args, 1)?, "matches pattern")?;
            if text.len() > MAX_OUTPUT_BYTES || pattern.len() > MAX_OUTPUT_BYTES {
                return Err("builtin input exceeds byte limit".into());
            }
            let regex = Regex::new(pattern).map_err(|e| format!("invalid pattern: {e}"))?;
            Value::Bool(regex.is_match(text))
        }
        "concat" => match (arg(args, 0)?, arg(args, 1)?) {
            (Value::String(left), Value::String(right)) => {
                if left.len().saturating_add(right.len()) > MAX_OUTPUT_BYTES {
                    return Err("builtin output exceeds byte limit".into());
                }
                Value::String(format!("{left}{right}"))
            }
            (Value::Array(left), Value::Array(right)) => {
                let count = left.len().saturating_add(right.len());
                if count > MAX_OUTPUT_ITEMS {
                    return Err("builtin output exceeds item limit".into());
                }
                bounded_value(arg(args, 0)?)?;
                bounded_value(arg(args, 1)?)?;
                let mut out = Vec::with_capacity(count);
                out.extend(left.iter().map(duplicate_value));
                out.extend(right.iter().map(duplicate_value));
                Value::Array(out)
            }
            (Value::Object(left), Value::Object(right)) => {
                let count = left.len().saturating_add(right.len());
                if count > MAX_OUTPUT_ITEMS {
                    return Err("builtin output exceeds item limit".into());
                }
                bounded_value(arg(args, 0)?)?;
                bounded_value(arg(args, 1)?)?;
                let mut out = left
                    .iter()
                    .map(|(key, value)| (key.to_owned(), duplicate_value(value)))
                    .collect::<serde_json::Map<_, _>>();
                out.extend(
                    right
                        .iter()
                        .map(|(key, value)| (key.to_owned(), duplicate_value(value))),
                );
                Value::Object(out)
            }
            _ => return Err("concat expects two texts, lists, or objects".into()),
        },
        "split" => {
            let text = as_str(arg(args, 0)?, "split text")?;
            let separator = as_str(arg(args, 1)?, "split separator")?;
            if text.len() > MAX_OUTPUT_BYTES {
                return Err("builtin output exceeds byte limit".into());
            }
            let item_count = if separator.is_empty() {
                text.chars().count()
            } else {
                text.matches(separator).count().saturating_add(1)
            };
            if item_count > MAX_OUTPUT_ITEMS {
                return Err("builtin output exceeds item limit".into());
            }
            let out: Vec<Value> = if separator.is_empty() {
                text.chars().map(|c| Value::String(c.to_string())).collect()
            } else {
                text.split(separator)
                    .map(|s| Value::String(s.to_owned()))
                    .collect()
            };
            bounded(&out)?;
            Value::Array(out)
        }
        "sort_by_key" => sort_by_key(arg(args, 0)?, arg(args, 1)?)?,
        "pluck" => pluck(arg(args, 0)?, arg(args, 1)?)?,
        _ => return Err(format!("unknown function: {name}")),
    };
    bounded_value(&value)?;
    Ok(value)
}

fn arg(args: &[Value], index: usize) -> Result<&Value, String> {
    args.get(index)
        .ok_or_else(|| "missing builtin argument".to_string())
}

fn status(args: &[Value], resolve: &impl Fn(&str) -> Value, accepted: &[&str]) -> Value {
    let resolved;
    let value = if let Some(value) = args.first() {
        value
    } else {
        resolved = resolve("status");
        &resolved
    };
    Value::Bool(value.as_str().is_some_and(|s| accepted.contains(&s)))
}

fn length(value: &Value) -> Result<i64, String> {
    let n = match value {
        Value::Null => 0,
        Value::String(s) => s.chars().count(),
        Value::Array(a) => a.len(),
        Value::Object(o) => o.len(),
        _ => return Err("len expects null, text, list, or object".into()),
    };
    i64::try_from(n).map_err(|_| "length overflow".into())
}

fn stringify(value: &Value) -> Result<String, String> {
    match value {
        Value::String(s) => Ok(s.to_owned()),
        Value::Null => Ok("null".into()),
        Value::Bool(v) => Ok(v.to_string()),
        Value::Number(v) => Ok(v.to_string()),
        _ => serde_json::to_string(value).map_err(|e| e.to_string()),
    }
}

fn normalize(value: &Value) -> Result<String, String> {
    let text = as_str(value, "normalize_label value")?;
    if text.len() > MAX_OUTPUT_BYTES {
        return Err("builtin output exceeds byte limit".into());
    }
    let mut out = String::new();
    let mut separator = false;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            if separator && !out.is_empty() {
                if out.len().saturating_add(1) > MAX_OUTPUT_BYTES {
                    return Err("builtin output exceeds byte limit".into());
                }
                out.push('_');
            }
            for lowered in ch.to_lowercase() {
                let mut encoded = [0u8; 4];
                let bytes = lowered.encode_utf8(&mut encoded).len();
                if out.len().saturating_add(bytes) > MAX_OUTPUT_BYTES {
                    return Err("builtin output exceeds byte limit".into());
                }
                out.push(lowered);
            }
            separator = false;
        } else if !out.is_empty() {
            separator = true;
        }
    }
    Ok(out)
}

fn trim(value: &Value) -> Result<String, String> {
    let text = as_str(value, "trim value")?;
    if text.len() > MAX_OUTPUT_BYTES {
        return Err("builtin output exceeds byte limit".into());
    }
    Ok(text.trim().to_owned())
}

fn case_map(value: &Value, what: &str, upper: bool) -> Result<String, String> {
    let text = as_str(value, what)?;
    if text.len() > MAX_OUTPUT_BYTES {
        return Err("builtin output exceeds byte limit".into());
    }
    Ok(if upper {
        text.to_uppercase()
    } else {
        text.to_lowercase()
    })
}

fn get(value: &Value, key: &Value) -> Result<Value, String> {
    match (value, key) {
        (Value::Object(map), Value::String(k)) => {
            Ok(map.get(k).map(duplicate_value).unwrap_or(Value::Null))
        }
        (Value::Array(items), Value::Number(n)) => Ok(n
            .as_u64()
            .and_then(|i| items.get(usize::try_from(i).ok()?))
            .map(duplicate_value)
            .unwrap_or(Value::Null)),
        _ => Ok(Value::Null),
    }
}

fn contains(value: &Value, needle: &Value) -> Result<bool, String> {
    match value {
        Value::String(s) => Ok(needle.as_str().is_some_and(|n| s.contains(n))),
        Value::Array(a) => Ok(a.iter().any(|v| v == needle)),
        Value::Object(o) => Ok(needle.as_str().is_some_and(|k| o.contains_key(k))),
        _ => Err("contains expects text, list, or object".into()),
    }
}

fn index_of(value: &Value, needle: &Value) -> Result<Option<i64>, String> {
    match value {
        Value::Array(a) => Ok(a
            .iter()
            .position(|v| v == needle)
            .and_then(|i| i64::try_from(i).ok())),
        _ => Err("index_of expects list".into()),
    }
}

fn sort_by_key(value: &Value, field: &Value) -> Result<Value, String> {
    let field = as_str(field, "sort_by_key field")?;
    let items = value
        .as_array()
        .ok_or_else(|| "sort_by_key expects a list".to_string())?;
    bounded_value(value)?;
    if items.len() > MAX_OUTPUT_ITEMS {
        return Err("builtin output exceeds item limit".into());
    }
    for item in items {
        if !item.is_object() {
            return Err("sort_by_key expects list items to be objects".into());
        }
    }
    let keys: Vec<&Value> = items
        .iter()
        .map(|item| item.get(field).unwrap_or(&Value::Null))
        .collect();
    let mut order: Vec<usize> = (0..items.len()).collect();
    if keys
        .iter()
        .any(|key| matches!(key, Value::Array(_) | Value::Object(_)))
    {
        let serialized: Vec<Option<String>> = keys
            .iter()
            .map(|key| match key {
                Value::Array(_) | Value::Object(_) => Some(stringify(key).unwrap_or_default()),
                _ => None,
            })
            .collect();
        order.sort_by(|a, b| {
            let left = keys.get(*a).copied().unwrap_or(&Value::Null);
            let right = keys.get(*b).copied().unwrap_or(&Value::Null);
            let left_serialized = serialized.get(*a).and_then(Option::as_deref);
            let right_serialized = serialized.get(*b).and_then(Option::as_deref);
            compare_sort_key_cached(left, right, left_serialized, right_serialized)
                .then_with(|| a.cmp(b))
        });
    } else {
        order.sort_by(|a, b| {
            let left = keys.get(*a).copied().unwrap_or(&Value::Null);
            let right = keys.get(*b).copied().unwrap_or(&Value::Null);
            compare_sort_key(left, right).then_with(|| a.cmp(b))
        });
    }
    let sorted: Vec<Value> = order
        .into_iter()
        .map(|i| items.get(i).map(duplicate_value).unwrap_or(Value::Null))
        .collect();
    bounded(&sorted)?;
    Ok(Value::Array(sorted))
}

fn compare_sort_key(left: &Value, right: &Value) -> std::cmp::Ordering {
    compare_sort_key_cached(left, right, None, None)
}

fn compare_sort_key_cached(
    left: &Value,
    right: &Value,
    left_serialized: Option<&str>,
    right_serialized: Option<&str>,
) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let rank = |value: &Value| match value {
        Value::Null => 0,
        Value::Number(_) => 1,
        Value::String(_) => 2,
        Value::Bool(_) => 3,
        Value::Array(_) => 4,
        Value::Object(_) => 5,
    };
    let type_order = rank(left).cmp(&rank(right));
    if type_order != Ordering::Equal {
        return type_order;
    }
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => numeric_key_order(a, b),
        (Value::String(a), Value::String(b)) => a.cmp(b),
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        (Value::Array(_), Value::Array(_)) | (Value::Object(_), Value::Object(_)) => {
            left_serialized
                .unwrap_or_default()
                .cmp(right_serialized.unwrap_or_default())
        }
        _ => stringify(left)
            .unwrap_or_default()
            .cmp(&stringify(right).unwrap_or_default()),
    }
}

fn numeric_key_order(left: &serde_json::Number, right: &serde_json::Number) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let left_integer = left
        .as_i64()
        .map(i128::from)
        .or_else(|| left.as_u64().map(i128::from));
    let right_integer = right
        .as_i64()
        .map(i128::from)
        .or_else(|| right.as_u64().map(i128::from));
    match (left_integer, right_integer) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(a), None) => right
            .as_f64()
            .and_then(|b| b.partial_cmp(&(a as f64)))
            .map(Ordering::reverse)
            .unwrap_or_else(|| left.to_string().cmp(&right.to_string())),
        (None, Some(b)) => left
            .as_f64()
            .and_then(|a| a.partial_cmp(&(b as f64)))
            .unwrap_or_else(|| left.to_string().cmp(&right.to_string())),
        (None, None) => left
            .as_f64()
            .zip(right.as_f64())
            .and_then(|(a, b)| a.partial_cmp(&b))
            .unwrap_or_else(|| left.to_string().cmp(&right.to_string())),
    }
}

fn pluck(value: &Value, field: &Value) -> Result<Value, String> {
    let field = as_str(field, "pluck field")?;
    let items = value
        .as_array()
        .ok_or_else(|| "pluck expects a list".to_string())?;
    if items.len() > MAX_OUTPUT_ITEMS {
        return Err("builtin output exceeds item limit".into());
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let object = item
            .as_object()
            .ok_or_else(|| "pluck expects list items to be objects".to_string())?;
        out.push(
            object
                .get(field)
                .map(duplicate_value)
                .unwrap_or(Value::Null),
        );
    }
    bounded(&out)?;
    Ok(Value::Array(out))
}

fn as_str<'a>(value: &'a Value, what: &str) -> Result<&'a str, String> {
    value.as_str().ok_or_else(|| format!("{what} expects text"))
}
fn is_missing(value: &Value) -> bool {
    value.is_null()
}
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64().is_some_and(|n| n != 0.0),
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
    }
}
fn bounded(items: &[Value]) -> Result<(), String> {
    if items.len() > MAX_OUTPUT_ITEMS {
        return Err("builtin output exceeds item limit".into());
    }
    if serde_json::to_vec(items).map_err(|e| e.to_string())?.len() > MAX_OUTPUT_BYTES {
        Err("builtin output exceeds byte limit".into())
    } else {
        Ok(())
    }
}
fn bounded_value(value: &Value) -> Result<(), String> {
    if serde_json::to_string(value)
        .map_err(|e| e.to_string())?
        .len()
        > MAX_OUTPUT_BYTES
    {
        Err("builtin output exceeds byte limit".into())
    } else {
        Ok(())
    }
}
