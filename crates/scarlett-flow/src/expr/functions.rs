use super::eval::owned_value as duplicate_value;
use regex::Regex;
use serde_json::Value;
use std::cmp::Ordering;

const MAX_OUTPUT_ITEMS: usize = 16_384;
const MAX_OUTPUT_BYTES: usize = 256 * 1024;

pub(crate) fn arity(name: &str) -> Option<(usize, usize)> {
    assert!(name.len() <= MAX_OUTPUT_BYTES);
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SortOrder {
    Legacy,
    Exact,
}

pub(crate) fn call(
    name: &str,
    args: &[Value],
    resolve: &impl Fn(&str) -> Value,
    order: SortOrder,
) -> Result<Value, String> {
    assert!(args.len() <= MAX_OUTPUT_ITEMS);
    let (min, max) = arity(name).ok_or_else(|| format!("unknown function: {name}"))?;
    if args.len() < min || args.len() > max {
        return Err(format!("function {name} expects {min}..{max} arguments"));
    }
    let value = dispatch(name, args, resolve, order)?;
    bounded_value(&value)?;
    Ok(value)
}

fn dispatch(
    name: &str,
    args: &[Value],
    resolve: &impl Fn(&str) -> Value,
    order: SortOrder,
) -> Result<Value, String> {
    assert!(args.len() <= MAX_OUTPUT_ITEMS);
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
        "default" => default_value(arg(args, 0)?, arg(args, 1)?),
        "get" => get(arg(args, 0)?, arg(args, 1)?)?,
        "contains" => Value::Bool(contains(arg(args, 0)?, arg(args, 1)?)?),
        "index_of" => index_of_value(arg(args, 0)?, arg(args, 1)?)?,
        "starts_with" => starts_with_value(arg(args, 0)?, arg(args, 1)?)?,
        "ends_with" => ends_with_value(arg(args, 0)?, arg(args, 1)?)?,
        "matches" => matches_value(arg(args, 0)?, arg(args, 1)?)?,
        "concat" => concat_value(arg(args, 0)?, arg(args, 1)?)?,
        "split" => split_value(arg(args, 0)?, arg(args, 1)?)?,
        "sort_by_key" => sort_by_key(arg(args, 0)?, arg(args, 1)?, order)?,
        "pluck" => pluck(arg(args, 0)?, arg(args, 1)?)?,
        _ => return Err(format!("unknown function: {name}")),
    };
    Ok(value)
}

fn default_value(first: &Value, second: &Value) -> Value {
    if is_missing(first) {
        duplicate_value(second)
    } else {
        duplicate_value(first)
    }
}

fn index_of_value(value: &Value, needle: &Value) -> Result<Value, String> {
    match index_of(value, needle)? {
        Some(found) => Ok(Value::Number(serde_json::Number::from(found))),
        None => Ok(Value::Null),
    }
}

fn starts_with_value(text_value: &Value, prefix_value: &Value) -> Result<Value, String> {
    let text = as_str(text_value, "starts_with text")?;
    let prefix = as_str(prefix_value, "starts_with prefix")?;
    Ok(Value::Bool(text.starts_with(prefix)))
}

fn ends_with_value(text_value: &Value, suffix_value: &Value) -> Result<Value, String> {
    let text = as_str(text_value, "ends_with text")?;
    let suffix = as_str(suffix_value, "ends_with suffix")?;
    Ok(Value::Bool(text.ends_with(suffix)))
}

fn matches_value(text_value: &Value, pattern_value: &Value) -> Result<Value, String> {
    let text = as_str(text_value, "matches text")?;
    let pattern = as_str(pattern_value, "matches pattern")?;
    if text.len() > MAX_OUTPUT_BYTES {
        return Err("builtin input exceeds byte limit".into());
    }
    if pattern.len() > MAX_OUTPUT_BYTES {
        return Err("builtin input exceeds byte limit".into());
    }
    let regex = Regex::new(pattern).map_err(|e| format!("invalid pattern: {e}"))?;
    Ok(Value::Bool(regex.is_match(text)))
}

fn concat_value(left_value: &Value, right_value: &Value) -> Result<Value, String> {
    if let (Value::String(left_text), Value::String(right_text)) = (left_value, right_value) {
        let total = checked_add_usize(left_text.len(), right_text.len())?;
        if total > MAX_OUTPUT_BYTES {
            return Err("builtin output exceeds byte limit".into());
        }
        return Ok(Value::String(format!("{left_text}{right_text}")));
    }
    if let (Value::Array(left_items), Value::Array(right_items)) = (left_value, right_value) {
        return concat_array(left_items, right_items, left_value, right_value);
    }
    if let (Value::Object(left_map), Value::Object(right_map)) = (left_value, right_value) {
        return concat_object(left_map, right_map, left_value, right_value);
    }
    Err("concat expects two texts, lists, or objects".into())
}

fn concat_array(
    left_items: &[Value],
    right_items: &[Value],
    left_value: &Value,
    right_value: &Value,
) -> Result<Value, String> {
    let total = checked_add_usize(left_items.len(), right_items.len())?;
    if total > MAX_OUTPUT_ITEMS {
        return Err("builtin output exceeds item limit".into());
    }
    bounded_value(left_value)?;
    bounded_value(right_value)?;
    let mut out: Vec<Value> = Vec::with_capacity(total);
    out.extend(left_items.iter().map(duplicate_value));
    out.extend(right_items.iter().map(duplicate_value));
    Ok(Value::Array(out))
}

fn concat_object(
    left_map: &serde_json::Map<String, Value>,
    right_map: &serde_json::Map<String, Value>,
    left_value: &Value,
    right_value: &Value,
) -> Result<Value, String> {
    let total = checked_add_usize(left_map.len(), right_map.len())?;
    if total > MAX_OUTPUT_ITEMS {
        return Err("builtin output exceeds item limit".into());
    }
    bounded_value(left_value)?;
    bounded_value(right_value)?;
    let mut out: serde_json::Map<String, Value> = serde_json::Map::new();
    out.extend(
        left_map
            .iter()
            .map(|(key, item)| (key.to_owned(), duplicate_value(item))),
    );
    out.extend(
        right_map
            .iter()
            .map(|(key, item)| (key.to_owned(), duplicate_value(item))),
    );
    Ok(Value::Object(out))
}

fn split_value(text_value: &Value, separator_value: &Value) -> Result<Value, String> {
    let text = as_str(text_value, "split text")?;
    let separator = as_str(separator_value, "split separator")?;
    if text.len() > MAX_OUTPUT_BYTES {
        return Err("builtin output exceeds byte limit".into());
    }
    let item_count = if separator.is_empty() {
        text.chars().count()
    } else {
        checked_add_usize(text.matches(separator).count(), 1)?
    };
    if item_count > MAX_OUTPUT_ITEMS {
        return Err("builtin output exceeds item limit".into());
    }
    let out: Vec<Value> = if separator.is_empty() {
        text.chars()
            .map(|ch| Value::String(ch.to_string()))
            .collect()
    } else {
        text.split(separator)
            .map(|part| Value::String(part.to_owned()))
            .collect()
    };
    bounded(&out)?;
    Ok(Value::Array(out))
}

fn arg(args: &[Value], index: usize) -> Result<&Value, String> {
    args.get(index)
        .ok_or_else(|| "missing builtin argument".to_string())
}

fn status(args: &[Value], resolve: &impl Fn(&str) -> Value, accepted: &[&str]) -> Value {
    let resolved;
    let value = if let Some(first) = args.first() {
        first
    } else {
        resolved = resolve("status");
        &resolved
    };
    let matched = value.as_str().is_some_and(|s| accepted.contains(&s));
    Value::Bool(matched)
}

fn length(value: &Value) -> Result<i64, String> {
    let n = if let Value::Null = value {
        0
    } else if let Value::String(s) = value {
        s.chars().count()
    } else if let Value::Array(a) = value {
        a.len()
    } else if let Value::Object(o) = value {
        o.len()
    } else {
        return Err("len expects null, text, list, or object".into());
    };
    i64::try_from(n).map_err(|_| "length overflow".into())
}

fn stringify(value: &Value) -> Result<String, String> {
    if let Value::String(s) = value {
        return Ok(s.to_owned());
    }
    if let Value::Null = value {
        return Ok("null".into());
    }
    if let Value::Bool(v) = value {
        return Ok(v.to_string());
    }
    if let Value::Number(v) = value {
        return Ok(v.to_string());
    }
    serde_json::to_string(value).map_err(|e| e.to_string())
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
            push_separator(&mut out, separator)?;
            push_lowered(&mut out, ch)?;
            separator = false;
        } else if !out.is_empty() {
            separator = true;
        }
    }
    Ok(out)
}

fn push_separator(out: &mut String, separator: bool) -> Result<(), String> {
    if separator && !out.is_empty() {
        let next_len = checked_add_usize(out.len(), 1)?;
        if next_len > MAX_OUTPUT_BYTES {
            return Err("builtin output exceeds byte limit".into());
        }
        out.push('_');
    }
    Ok(())
}

fn push_lowered(out: &mut String, ch: char) -> Result<(), String> {
    for lowered in ch.to_lowercase() {
        let byte_len = lowered.len_utf8();
        let next_len = checked_add_usize(out.len(), byte_len)?;
        if next_len > MAX_OUTPUT_BYTES {
            return Err("builtin output exceeds byte limit".into());
        }
        out.push(lowered);
    }
    Ok(())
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
    if upper {
        Ok(text.to_uppercase())
    } else {
        Ok(text.to_lowercase())
    }
}

fn get(value: &Value, key: &Value) -> Result<Value, String> {
    if let (Value::Object(map), Value::String(k)) = (value, key) {
        return Ok(match map.get(k) {
            Some(found) => duplicate_value(found),
            None => Value::Null,
        });
    }
    if let (Value::Array(items), Value::Number(n)) = (value, key) {
        if let Some(index) = n.as_u64() {
            let converted = usize::try_from(index).map_err(|_| "get index overflow".to_string())?;
            return Ok(match items.get(converted) {
                Some(found) => duplicate_value(found),
                None => Value::Null,
            });
        }
    }
    Ok(Value::Null)
}

fn contains(value: &Value, needle: &Value) -> Result<bool, String> {
    if let Value::String(s) = value {
        return Ok(needle.as_str().is_some_and(|n| s.contains(n)));
    }
    if let Value::Array(a) = value {
        return Ok(a.iter().any(|item| item == needle));
    }
    if let Value::Object(o) = value {
        return Ok(needle.as_str().is_some_and(|k| o.contains_key(k)));
    }
    Err("contains expects text, list, or object".into())
}

fn index_of(value: &Value, needle: &Value) -> Result<Option<i64>, String> {
    let items = value
        .as_array()
        .ok_or_else(|| "index_of expects list".to_string())?;
    for (idx, item) in items.iter().enumerate() {
        if item == needle {
            let converted = i64::try_from(idx).map_err(|_| "index overflow".to_string())?;
            return Ok(Some(converted));
        }
    }
    Ok(None)
}

fn sort_by_key(value: &Value, field: &Value, numbers: SortOrder) -> Result<Value, String> {
    let field = as_str(field, "sort_by_key field")?;
    let items = value
        .as_array()
        .ok_or_else(|| "sort_by_key expects a list".to_string())?;
    bounded_value(value)?;
    if items.len() > MAX_OUTPUT_ITEMS {
        return Err("builtin output exceeds item limit".into());
    }
    if items.iter().any(|item| !item.is_object()) {
        return Err("sort_by_key expects list items to be objects".into());
    }
    let keys: Vec<&Value> = items
        .iter()
        .map(|item| match item.get(field) {
            Some(found) => found,
            None => &Value::Null,
        })
        .collect();
    let mut order: Vec<usize> = (0..items.len()).collect();
    if keys.iter().any(|key| key.is_array() || key.is_object()) {
        let serialized = serialize_keys(&keys);
        sort_complex(&mut order, &keys, &serialized, numbers);
    } else {
        sort_simple(&mut order, &keys, numbers);
    }
    let sorted: Vec<Value> = order
        .iter()
        .map(|idx| match items.get(*idx) {
            Some(item) => duplicate_value(item),
            None => Value::Null,
        })
        .collect();
    bounded(&sorted)?;
    Ok(Value::Array(sorted))
}

fn serialize_keys(keys: &[&Value]) -> Vec<Option<String>> {
    keys.iter()
        .map(|key| {
            if key.is_array() || key.is_object() {
                Some(match stringify(key) {
                    Ok(text) => text,
                    Err(_) => String::new(),
                })
            } else {
                None
            }
        })
        .collect()
}

fn sort_complex(
    order: &mut [usize],
    keys: &[&Value],
    serialized: &[Option<String>],
    numbers: SortOrder,
) {
    order.sort_by(|a, b| {
        let (Some(left), Some(right)) = (keys.get(*a), keys.get(*b)) else {
            return a.cmp(b);
        };
        let left_serialized = serialized.get(*a).and_then(Option::as_deref);
        let right_serialized = serialized.get(*b).and_then(Option::as_deref);
        compare_sort_key_cached(left, right, left_serialized, right_serialized, numbers)
            .then_with(|| a.cmp(b))
    });
}

fn sort_simple(order: &mut [usize], keys: &[&Value], numbers: SortOrder) {
    order.sort_by(|a, b| {
        let (Some(left), Some(right)) = (keys.get(*a), keys.get(*b)) else {
            return a.cmp(b);
        };
        compare_sort_key_cached(left, right, None, None, numbers).then_with(|| a.cmp(b))
    });
}

fn compare_sort_key_cached(
    left: &Value,
    right: &Value,
    left_serialized: Option<&str>,
    right_serialized: Option<&str>,
    numbers: SortOrder,
) -> Ordering {
    let type_order = rank(left).cmp(&rank(right));
    if type_order != Ordering::Equal {
        return type_order;
    }
    if let (Value::Number(left_number), Value::Number(right_number)) = (left, right) {
        return match numbers {
            SortOrder::Legacy => numeric_key_order(left_number, right_number),
            SortOrder::Exact => match super::eval::numeric_compare(left_number, right_number) {
                Some(ordering) => ordering,
                None => Ordering::Equal,
            },
        };
    }
    if let (Value::String(left_text), Value::String(right_text)) = (left, right) {
        return left_text.cmp(right_text);
    }
    if let (Value::Bool(left_bool), Value::Bool(right_bool)) = (left, right) {
        return left_bool.cmp(right_bool);
    }
    if left.is_array() || left.is_object() {
        let left_text = match left_serialized {
            Some(text) => text,
            None => "",
        };
        let right_text = match right_serialized {
            Some(text) => text,
            None => "",
        };
        return left_text.cmp(right_text);
    }
    let left_text = match stringify(left) {
        Ok(text) => text,
        Err(_) => String::new(),
    };
    let right_text = match stringify(right) {
        Ok(text) => text,
        Err(_) => String::new(),
    };
    left_text.cmp(&right_text)
}

fn rank(value: &Value) -> usize {
    if value.is_null() {
        0
    } else if value.is_number() {
        1
    } else if value.is_string() {
        2
    } else if value.is_boolean() {
        3
    } else if value.is_array() {
        4
    } else {
        5
    }
}

fn numeric_key_order(left: &serde_json::Number, right: &serde_json::Number) -> Ordering {
    let left_integer = left
        .as_i64()
        .map(i128::from)
        .or_else(|| left.as_u64().map(i128::from));
    let right_integer = right
        .as_i64()
        .map(i128::from)
        .or_else(|| right.as_u64().map(i128::from));
    if let (Some(left_int), Some(right_int)) = (left_integer, right_integer) {
        return left_int.cmp(&right_int);
    }
    if let (Some(left_float), Some(right_float)) = (left.as_f64(), right.as_f64()) {
        if let Some(ordering) = left_float.partial_cmp(&right_float) {
            return ordering;
        }
    }
    left.to_string().cmp(&right.to_string())
}

fn pluck(value: &Value, field: &Value) -> Result<Value, String> {
    let field = as_str(field, "pluck field")?;
    let items = value
        .as_array()
        .ok_or_else(|| "pluck expects a list".to_string())?;
    if items.len() > MAX_OUTPUT_ITEMS {
        return Err("builtin output exceeds item limit".into());
    }
    let out: Vec<Value> = items
        .iter()
        .map(|item| {
            let object = item
                .as_object()
                .ok_or_else(|| "pluck expects list items to be objects".to_string())?;
            Ok(match object.get(field) {
                Some(found) => duplicate_value(found),
                None => Value::Null,
            })
        })
        .collect::<Result<Vec<Value>, String>>()?;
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
    if let Value::Null = value {
        return false;
    }
    if let Value::Bool(v) = value {
        return *v;
    }
    if let Value::Number(v) = value {
        return v.as_f64().is_some_and(|n| n != 0.0);
    }
    if let Value::String(v) = value {
        return !v.is_empty();
    }
    if let Value::Array(v) = value {
        return !v.is_empty();
    }
    if let Value::Object(v) = value {
        return !v.is_empty();
    }
    false
}

fn bounded(items: &[Value]) -> Result<(), String> {
    if items.len() > MAX_OUTPUT_ITEMS {
        return Err("builtin output exceeds item limit".into());
    }
    let serialized = serde_json::to_vec(items).map_err(|e| e.to_string())?;
    if serialized.len() > MAX_OUTPUT_BYTES {
        return Err("builtin output exceeds byte limit".into());
    }
    Ok(())
}

fn bounded_value(value: &Value) -> Result<(), String> {
    let serialized = serde_json::to_string(value).map_err(|e| e.to_string())?;
    if serialized.len() > MAX_OUTPUT_BYTES {
        return Err("builtin output exceeds byte limit".into());
    }
    Ok(())
}

fn checked_add_usize(left: usize, right: usize) -> Result<usize, String> {
    left.checked_add(right)
        .ok_or_else(|| "usize addition overflow".to_string())
}
