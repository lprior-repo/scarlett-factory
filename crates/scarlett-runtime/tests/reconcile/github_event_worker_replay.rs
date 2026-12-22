use scarlett_runtime::reconcile::github_event_worker::{
    LeaseGetter, LeaseProvider, PubsubSurface, get_lease_provider, is_factory_ingested_event,
    normalize_settings, parse_event,
};
use serde_json::{Value, json};
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/github_event_worker_capture.jsonl");

fn rows(function: &str) -> Result<Vec<Value>, Box<dyn Error>> {
    let mut out = Vec::new();
    for line in FIXTURE.lines().filter(|line| !line.is_empty()) {
        let row: Value = serde_json::from_str(line)?;
        if row.get("fn").and_then(Value::as_str) == Some(function) {
            out.push(row);
        }
    }
    Ok(out)
}

fn name_of(row: &Value) -> &str {
    row.get("name").and_then(Value::as_str).unwrap_or("")
}

fn field<'a>(row: &'a Value, key: &str) -> Result<&'a Value, Box<dyn Error>> {
    row.get(key)
        .ok_or_else(|| format!("row {} missing {key}", name_of(row)).into())
}

fn js_value(value: &Value) -> Value {
    match value {
        Value::Number(number) => number.as_f64().map_or(Value::Null, |number| {
            if number == 0.0 {
                json!(0.0)
            } else {
                json!(number)
            }
        }),
        Value::Array(items) => Value::Array(items.iter().map(js_value).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), js_value(item)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn assert_js_eq(actual: &Value, expected: &Value, label: &str) {
    assert_eq!(js_value(actual), js_value(expected), "{label}");
}

#[test]
fn parse_event_matches_js() -> TestResult {
    let rows = rows("parseEvent")?;
    assert_eq!(rows.len(), 172, "parseEvent rows");
    for row in &rows {
        let actual = parse_event(field(row, "input")?).map_or(Value::Null, |parsed| {
            json!({
                "event": parsed.event,
                "deliveryId": parsed.delivery_id,
                "payload": parsed.payload,
            })
        });
        assert_js_eq(
            &actual,
            field(row, "expected")?,
            &format!("parseEvent({})", name_of(row)),
        );
    }
    Ok(())
}

#[test]
fn is_factory_ingested_event_matches_js() -> TestResult {
    let rows = rows("isFactoryIngestedEvent")?;
    assert_eq!(rows.len(), 362, "isFactoryIngestedEvent rows");
    for row in &rows {
        let input = field(row, "input")?;
        let event = field(input, "event")?
            .as_str()
            .ok_or("event must be a string")?;
        let payload = field(input, "payload")?
            .as_object()
            .ok_or("payload must be an object")?;
        let actual = Value::Bool(is_factory_ingested_event(event, payload));
        assert_js_eq(
            &actual,
            field(row, "expected")?,
            &format!("isFactoryIngestedEvent({})", name_of(row)),
        );
    }
    Ok(())
}

#[test]
fn normalize_settings_matches_js() -> TestResult {
    let rows = rows("normalizeSettings")?;
    assert_eq!(rows.len(), 124, "normalizeSettings rows");
    for row in &rows {
        let actual = normalize_settings(row.get("input"));
        assert_js_eq(
            &actual,
            field(row, "expected")?,
            &format!("normalizeSettings({})", name_of(row)),
        );
    }
    Ok(())
}

#[test]
fn get_lease_provider_matches_js() -> TestResult {
    let rows = rows("getLeaseProvider")?;
    assert_eq!(rows.len(), 101, "getLeaseProvider rows");
    for row in &rows {
        let input = field(row, "input")?;
        let function_members: Vec<&str> = field(input, "functionMethods")?
            .as_array()
            .ok_or("functionMethods must be an array")?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let get_lease_provider_field = match input.get("getLeaseProviderFunction") {
            None => LeaseGetter::NotAFunction,
            Some(descriptor) => LeaseGetter::Function {
                returns: descriptor.get("returns"),
            },
        };
        let surface = PubsubSurface {
            get_lease_provider: get_lease_provider_field,
            function_members: &function_members,
        };
        let actual = match get_lease_provider(&surface) {
            LeaseProvider::Pubsub => json!({ "kind": "pubsub" }),
            LeaseProvider::Noop => json!({ "kind": "noop" }),
            LeaseProvider::Returned(value) => json!({ "kind": "returned", "value": value }),
        };
        assert_js_eq(
            &actual,
            field(row, "expected")?,
            &format!("getLeaseProvider({})", name_of(row)),
        );
    }
    Ok(())
}
