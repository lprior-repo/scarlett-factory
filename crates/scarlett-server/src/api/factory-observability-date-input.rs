use scarlett_runtime::js_date::parse_js_date;
use serde_json::Value;

pub(super) const TIME_CLIP_MS: i64 = 8_640_000_000_000_000;

/// serde_json's standard parser recursion limit (`remaining_depth: 128`);
/// the join walk stays within the same bound.
const JOIN_DEPTH_LIMIT: usize = 128;

pub(super) const DATE_ISSUE: &str = "Invalid input: expected date, received Date";
pub(super) const DATE_OBJECT_ISSUE: &str = "Invalid input: expected date, received object";
pub(super) const DATE_ARRAY_ISSUE: &str = "Invalid input: expected date, received array";

/// JSON-only equivalent of `new Date(value)`, sharing the scanner and
/// local-time rules used by the other native Date consumers. A thrown
/// primitive conversion reports the received JSON shape; an invalid Date
/// reports the pinned default issue.
pub(super) fn coerce(value: &Value) -> Result<i64, &'static str> {
    match value {
        Value::Null => Ok(0),
        Value::Bool(flag) => Ok(i64::from(*flag)),
        Value::Number(number) => number
            .as_f64()
            .filter(|ms| ms.abs() <= TIME_CLIP_MS as f64)
            // TimeClip's checked range is well inside i64; JS truncates toward zero.
            .map(|ms| ms as i64)
            .ok_or(DATE_ISSUE),
        Value::String(text) => parse_js_date(text).ok_or(DATE_ISSUE),
        Value::Array(items) => {
            join_array(items).and_then(|text| parse_js_date(&text).ok_or(DATE_ISSUE))
        }
        Value::Object(map) => {
            // `String(obj)` throws when an own `toString` is not callable; the
            // default "[object Object]" is never a parseable date.
            if map.contains_key("toString") {
                Err(DATE_OBJECT_ISSUE)
            } else {
                Err(DATE_ISSUE)
            }
        }
    }
}

/// `Array.prototype.toString` join semantics on an explicit stack bounded by
/// serde_json's standard parser depth limit: elements flatten with commas,
/// `null` stringifies empty, and an own noncallable `toString` on any object
/// element throws and classifies as the enclosing array.
fn join_array(items: &[Value]) -> Result<String, &'static str> {
    let mut out = String::new();
    let mut stack: Vec<(&[Value], usize)> = Vec::with_capacity(JOIN_DEPTH_LIMIT + 1);
    stack.push((items, 0));
    loop {
        let Some(&(slice, index)) = stack.last() else {
            break;
        };
        let Some(item) = slice.get(index) else {
            stack.pop();
            continue;
        };
        if let Some(frame) = stack.last_mut() {
            frame.1 = index + 1;
        }
        if index != 0 {
            out.push(',');
        }
        match item {
            Value::Null => {}
            Value::String(text) => out.push_str(text),
            Value::Number(_) | Value::Bool(_) => {
                scarlett_core::contracts::js_json::write_js_value(item, &mut out)
            }
            Value::Object(map) => {
                if map.contains_key("toString") {
                    return Err(DATE_ARRAY_ISSUE);
                }
                out.push_str("[object Object]");
            }
            Value::Array(nested) => {
                if stack.len() <= JOIN_DEPTH_LIMIT {
                    stack.push((nested, 0));
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn clips_numeric_inputs_and_coerces_null_and_booleans() {
        for (input, expected) in [
            (json!(null), Ok(0)),
            (json!(false), Ok(0)),
            (json!(true), Ok(1)),
            (json!(-1.9), Ok(-1)),
            (json!(TIME_CLIP_MS), Ok(TIME_CLIP_MS)),
            (json!(-TIME_CLIP_MS - 1), Err(DATE_ISSUE)),
            (json!("+275760-09-13T00:00:00.000Z"), Ok(TIME_CLIP_MS)),
            (json!({}), Err(DATE_ISSUE)),
            (json!([]), Err(DATE_ISSUE)),
            (json!(["2026-02-10T00:00Z"]), Ok(1_770_681_600_000)),
            (
                json!(["2026-02-10T00:00Z", ["2026-02-10T00:00Z"]]),
                Err(DATE_ISSUE),
            ),
            (json!(["2026-02-10T00:00Z", null]), Err(DATE_ISSUE)),
            (json!([["2026-02-10T00:00Z"]]), Ok(1_770_681_600_000)),
        ] {
            assert_eq!(coerce(&input), expected, "{input}");
        }
    }

    #[test]
    fn reports_thrown_primitive_conversions_by_received_shape() {
        for (input, expected) in [
            (json!({"toString": "x"}), Err(DATE_OBJECT_ISSUE)),
            (json!({"toString": null}), Err(DATE_OBJECT_ISSUE)),
            (json!({"toString": 2026}), Err(DATE_OBJECT_ISSUE)),
            (
                json!({"toString": "2026-02-10T00:00Z"}),
                Err(DATE_OBJECT_ISSUE),
            ),
            (json!([2026, {"toString": "x"}]), Err(DATE_ARRAY_ISSUE)),
            (json!([[{"toString": "x"}]]), Err(DATE_ARRAY_ISSUE)),
            (json!([{"nested": {"toString": "x"}}]), Err(DATE_ISSUE)),
            (json!({"valueOf": "x"}), Err(DATE_ISSUE)),
        ] {
            assert_eq!(coerce(&input), expected, "{input}");
        }
    }
}
