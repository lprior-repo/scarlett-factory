use super::*;

pub(super) fn valid_unary(op: &str) -> bool {
    op == "!" || op == "+" || op == "-" || op == "not"
}

pub(super) fn valid_binary(op: &str) -> bool {
    op == "=="
        || op == "!="
        || op == "in"
        || op == "+"
        || op == "-"
        || op == "*"
        || op == "/"
        || op == "%"
        || op == "<"
        || op == "<="
        || op == ">"
        || op == ">="
}

pub(super) fn bounded_values(values: &[Value], keys: &[String]) -> Result<(), String> {
    let mut writer = CountingWriter {
        count: 2,
        limit: MAX_PAYLOAD_BYTES,
    };
    let mut seen_keys = 0usize;
    for key in keys.iter() {
        if seen_keys > 0 {
            writer.count = writer.count.saturating_add(1);
        }
        seen_keys += 1;
        serde_json::to_writer(&mut writer, key).map_err(|error| error.to_string())?;
    }
    assert_eq!(seen_keys, keys.len(), "every key must be counted");
    let mut seen_values = 0usize;
    for value in values.iter() {
        if seen_values > 0 || !keys.is_empty() {
            writer.count = writer.count.saturating_add(1);
        }
        seen_values += 1;
        serde_json::to_writer(&mut writer, value).map_err(|error| error.to_string())?;
    }
    assert_eq!(seen_values, values.len(), "every value must be counted");
    Ok(())
}

pub(super) fn json_size(value: &Value) -> Result<usize, String> {
    let scalar = match value {
        Value::Null => Some(4),
        Value::Bool(true) => Some(4),
        Value::Bool(false) => Some(5),
        Value::Number(number) => Some(number.as_str().len()),
        Value::String(text) if text.is_empty() => Some(2),
        Value::String(_) | Value::Array(_) | Value::Object(_) => None,
    };
    if let Some(size) = scalar {
        assert!(size > 0, "scalar sizes must be positive");
        return Ok(size);
    }
    let mut writer = CountingWriter {
        count: 0,
        limit: MAX_LIVE_BYTES,
    };
    serde_json::to_writer(&mut writer, value).map_err(|error| error.to_string())?;
    assert!(writer.count > 0, "non-scalar values must serialize");
    Ok(writer.count)
}

pub(super) fn bounded_result(value: Value, size: usize) -> Result<Value, String> {
    assert!(
        size <= MAX_LIVE_BYTES,
        "result size must respect the live limit"
    );
    if size > MAX_PAYLOAD_BYTES {
        Err("expression output exceeds byte limit".into())
    } else {
        Ok(value)
    }
}

pub(super) fn binary(op: &str, a: &Value, b: &Value) -> Result<Value, String> {
    assert!(!op.is_empty(), "binary operators must be named");
    match op {
        "==" => Ok(Value::Bool(eval::exact_equal(a, b))),
        "!=" => Ok(Value::Bool(!eval::exact_equal(a, b))),
        "+" => eval::add(a, b),
        "-" | "*" | "/" | "%" => eval::arithmetic(op, a, b),
        "<" | "<=" | ">" | ">=" => eval::compare(op, a, b),
        "in" => contains(a, b),
        other => Err(format!("unknown binary operator {other}")),
    }
}

pub(super) fn contains(needle: &Value, haystack: &Value) -> Result<Value, String> {
    match haystack {
        Value::Array(items) => Ok(Value::Bool(
            items.iter().any(|item| eval::exact_equal(needle, item)),
        )),
        Value::String(text) => {
            let needle_text = needle
                .as_str()
                .ok_or_else(|| "`in` on a string requires a string needle".to_string())?;
            Ok(Value::Bool(text.contains(needle_text)))
        }
        Value::Object(map) => {
            let key = needle
                .as_str()
                .ok_or_else(|| "`in` on an object requires a string needle".to_string())?;
            Ok(Value::Bool(map.contains_key(key)))
        }
        other => Err(format!("`in` is not defined for {other:?}")),
    }
}

