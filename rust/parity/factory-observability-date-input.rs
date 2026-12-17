use factory_decisions::js_date::parse_js_date;
use serde_json::Value;

pub(super) const TIME_CLIP_MS: i64 = 8_640_000_000_000_000;

/// JSON-only equivalent of `new Date(value)`, sharing the scanner and
/// local-time rules used by the other native Date consumers.
pub(super) fn coerce(value: &Value) -> Option<i64> {
    match value {
        Value::Null => Some(0),
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => number
            .as_f64()
            .filter(|ms| ms.abs() <= TIME_CLIP_MS as f64)
            // TimeClip's checked range is well inside i64; JS truncates toward zero.
            .map(|ms| ms as i64),
        Value::String(text) => parse_js_date(text),
        Value::Array(items) => {
            let mut text = String::new();
            join_array(items, &mut text);
            parse_js_date(&text)
        }
        Value::Object(_) => None,
    }
}

fn join_array(items: &[Value], out: &mut String) {
    for (index, item) in items.iter().enumerate() {
        if index != 0 {
            out.push(',');
        }
        match item {
            Value::Null => {}
            Value::Array(items) => join_array(items, out),
            Value::String(text) => out.push_str(text),
            Value::Object(_) => out.push_str("[object Object]"),
            Value::Number(_) | Value::Bool(_) => {
                mastra_contracts::js_json::write_js_value(item, out)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn clips_numeric_inputs_and_coerces_null_and_booleans() {
        for (input, expected) in [
            (json!(null), Some(0)),
            (json!(false), Some(0)),
            (json!(true), Some(1)),
            (json!(-1.9), Some(-1)),
            (json!(TIME_CLIP_MS), Some(TIME_CLIP_MS)),
            (json!(-TIME_CLIP_MS - 1), None),
            (json!("+275760-09-13T00:00:00.000Z"), Some(TIME_CLIP_MS)),
            (json!({}), None),
            (json!([]), None),
            (json!(["2026-02-10T00:00Z"]), Some(1_770_681_600_000)),
        ] {
            assert_eq!(coerce(&input), expected, "{input}");
        }
    }
}
