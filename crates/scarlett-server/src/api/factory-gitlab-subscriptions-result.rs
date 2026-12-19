use chrono::{DateTime, SecondsFormat};
use scarlett_core::contracts::gitlab_subscription_key::merge_request_url;
use scarlett_core::contracts::js_json::write_js_value;
use serde_json::{Map, Number, Value};

use super::super::factory_js_text::is_whitespace;

pub(super) fn project_subscriptions(rows: &[Value]) -> Result<Value, &'static str> {
    rows.iter()
        .map(project_subscription)
        .collect::<Result<Vec<_>, _>>()
        .map(|subscriptions| serde_json::json!({ "subscriptions": subscriptions }))
}

fn project_subscription(row: &Value) -> Result<Value, &'static str> {
    let id = row.get("id");
    let data = row
        .get("data")
        .ok_or("Cannot read properties of undefined (reading 'projectPath')")?;
    if data.is_null() {
        return Err("Cannot read properties of null (reading 'projectPath')");
    }
    let project_path = data.get("projectPath");
    let host = data.get("host");
    let change_request_id = data.get("changeRequestId");
    let updated_at = row
        .get("updatedAt")
        .ok_or("Cannot read properties of undefined (reading 'toISOString')")?;
    let updated_at = updated_at
        .as_str()
        .ok_or("subscription.updatedAt.toISOString is not a function")?;
    let updated_at = DateTime::parse_from_rfc3339(updated_at)
        .map(|date| date.to_utc().to_rfc3339_opts(SecondsFormat::Millis, true))
        .map_err(|_| "Invalid time value")?;
    let host = match host {
        Some(Value::String(host)) => host,
        Some(Value::Null) => return Err("Cannot read properties of null (reading 'trim')"),
        None => return Err("Cannot read properties of undefined (reading 'trim')"),
        Some(_) => return Err("host.trim is not a function"),
    };
    let path = match project_path {
        Some(Value::String(path)) => path,
        Some(Value::Null) => return Err("Cannot read properties of null (reading 'replace')"),
        None => return Err("Cannot read properties of undefined (reading 'replace')"),
        Some(_) => return Err("projectPath.replace is not a function"),
    };

    let mut result = Map::new();
    insert_defined(&mut result, "id", id);
    insert_defined(&mut result, "repoFullName", project_path);
    result.insert(
        "pullRequestNumber".into(),
        javascript_number(change_request_id).map_or(Value::Null, Value::Number),
    );
    insert_defined(&mut result, "status", row.get("status"));
    result.insert("updatedAt".into(), Value::String(updated_at));
    result.insert(
        "url".into(),
        Value::String(merge_request_url(
            host,
            path,
            javascript_string(change_request_id),
        )),
    );
    Ok(Value::Object(result))
}

fn insert_defined(result: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        result.insert(key.to_owned(), value.clone());
    }
}

fn javascript_string(value: Option<&Value>) -> String {
    let mut result = String::new();
    write_javascript_string(value, &mut result);
    result
}

fn javascript_array_string(values: &[Value]) -> String {
    let mut result = String::new();
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            result.push(',');
        }
        if !value.is_null() {
            write_javascript_string(Some(value), &mut result);
        }
    }
    result
}

fn write_javascript_string(value: Option<&Value>, result: &mut String) {
    match value {
        None => result.push_str("undefined"),
        Some(Value::Null) => result.push_str("null"),
        Some(Value::String(text)) => result.push_str(text),
        Some(Value::Bool(value)) => result.push_str(if *value { "true" } else { "false" }),
        Some(value @ Value::Number(_)) => write_js_value(value, result),
        Some(Value::Array(values)) => {
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    result.push(',');
                }
                if !value.is_null() {
                    write_javascript_string(Some(value), result);
                }
            }
        }
        Some(Value::Object(_)) => result.push_str("[object Object]"),
    }
}

fn javascript_number(value: Option<&Value>) -> Option<Number> {
    let number = match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(value)) => f64::from(u8::from(*value)),
        Some(Value::Number(value)) => value.as_f64()?,
        Some(Value::String(value)) => parse_javascript_number(value),
        Some(Value::Array(values)) => {
            parse_javascript_number(&javascript_string(Some(&Value::Array(values.clone()))))
        }
        Some(Value::Object(_)) => f64::NAN,
    };
    if number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0 {
        Some(Number::from(number as i64))
    } else {
        Number::from_f64(number)
    }
}

fn parse_javascript_number(value: &str) -> f64 {
    let value = value.trim_matches(is_whitespace);
    if value.is_empty() {
        return 0.0;
    }
    match value {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    let radix = match value.as_bytes() {
        [b'0', b'x' | b'X', ..] => Some(16),
        [b'0', b'b' | b'B', ..] => Some(2),
        [b'0', b'o' | b'O', ..] => Some(8),
        _ => None,
    };
    radix.map_or_else(
        || value.parse::<f64>().unwrap_or(f64::NAN),
        |base| {
            let digits = &value[2..];
            if digits.starts_with('+') {
                return f64::NAN;
            }
            u64::from_str_radix(digits, base).map_or(f64::NAN, |number| number as f64)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::project_subscriptions;
    use serde_json::{Value, json};

    #[test]
    fn projects_the_route_fields_and_normalizes_timestamp_and_url() {
        let rows = [json!({
            "id": "sub-1",
            "status": "merged",
            "updatedAt": "2025-02-03T04:05:06.7+02:00",
            "data": {"host": " GitLab.Example. ", "projectPath": "/Group/App/", "changeRequestId": "0x2b"}
        })];
        assert_eq!(
            project_subscriptions(&rows),
            Ok(json!({"subscriptions": [{
                "id": "sub-1",
                "repoFullName": "/Group/App/",
                "pullRequestNumber": 43,
                "status": "merged",
                "updatedAt": "2025-02-03T02:05:06.700Z",
                "url": "https://gitlab.example/Group/App/-/merge_requests/0x2b"
            }]}))
        );
    }

    #[test]
    fn matches_javascript_number_coercion_for_missing_invalid_and_fractional_ids() {
        let rows = [
            row(json!({"changeRequestId": "  "})),
            row(json!({"changeRequestId": "invalid"})),
            row(json!({"changeRequestId": "17.25"})),
        ];
        assert_eq!(
            project_subscriptions(&rows),
            Ok(json!({"subscriptions": [
                {"id": "s", "pullRequestNumber": 0, "repoFullName": "Group/App", "status": "open", "updatedAt": "2025-01-01T00:00:00.000Z", "url": "https://gitlab.example/Group/App/-/merge_requests/  "},
                {"id": "s", "pullRequestNumber": null, "repoFullName": "Group/App", "status": "open", "updatedAt": "2025-01-01T00:00:00.000Z", "url": "https://gitlab.example/Group/App/-/merge_requests/invalid"},
                {"id": "s", "pullRequestNumber": 17.25, "repoFullName": "Group/App", "status": "open", "updatedAt": "2025-01-01T00:00:00.000Z", "url": "https://gitlab.example/Group/App/-/merge_requests/17.25"}
            ]}))
        );
    }

    #[test]
    fn missing_required_url_components_raise_original_type_errors() {
        let missing_host = json!({"updatedAt": "2025-01-01T00:00:00Z", "data": {}});
        assert_eq!(
            project_subscriptions(&[missing_host]),
            Err("Cannot read properties of undefined (reading 'trim')")
        );
        let null_path = row(json!({"host": "gitlab.example", "projectPath": null}));
        assert_eq!(
            project_subscriptions(&[null_path]),
            Err("Cannot read properties of null (reading 'replace')")
        );
    }

    #[test]
    fn invalid_dates_and_missing_rows_match_throwing_route_operations() {
        assert_eq!(
            project_subscriptions(&[json!({"data": {}, "updatedAt": "not a date"})]),
            Err("Invalid time value")
        );
        assert_eq!(
            project_subscriptions(&[json!({"data": {}})]),
            Err("Cannot read properties of undefined (reading 'toISOString')")
        );
    }

    fn row(data: Value) -> Value {
        let mut row = json!({
            "id": "s", "status": "open", "updatedAt": "2025-01-01T00:00:00Z",
            "data": {"host": "gitlab.example", "projectPath": "Group/App"}
        });
        if let (Some(target), Value::Object(input)) = (row["data"].as_object_mut(), data) {
            target.extend(input);
        }
        row
    }
}
