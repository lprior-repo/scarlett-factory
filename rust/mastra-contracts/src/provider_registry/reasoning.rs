//! `reasoning_options` parsing (netlify-BT7R5zDf.js:53835-53990, `toReasoningOption`/`parseReasoningOptions`).

use serde_json::{Map, Value, json};

/// `parseReasoningOptions`: a non-array yields nothing; each element is kept only if `toReasoningOption` accepts it.
pub fn parse_reasoning_options(raw: Option<&Value>) -> Vec<Value> {
    match raw {
        Some(Value::Array(items)) => items.iter().filter_map(to_reasoning_option).collect(),
        _ => Vec::new(),
    }
}

fn to_reasoning_option(raw: &Value) -> Option<Value> {
    let Value::Object(option) = raw else {
        return None;
    };
    match option.get("type")?.as_str()? {
        "toggle" => Some(json!({ "type": "toggle" })),
        "effort" => {
            let values = string_items(option.get("values"));
            (!values.is_empty()).then(|| json!({ "type": "effort", "values": values }))
        }
        "budget_tokens" => budget_tokens(option),
        _ => None,
    }
}

fn budget_tokens(option: &Map<String, Value>) -> Option<Value> {
    let min = option.get("min");
    let max = option.get("max");
    if !is_optional_number(min) || !is_optional_number(max) {
        return None;
    }
    let mut out = Map::new();
    out.insert("type".to_owned(), json!("budget_tokens"));
    if let Some(min) = min {
        out.insert("min".to_owned(), min.clone());
    }
    if let Some(max) = max {
        out.insert("max".to_owned(), max.clone());
    }
    Some(Value::Object(out))
}

/// `Array.isArray(value) ? value.filter(typeof === "string") : []`.
fn string_items(raw: Option<&Value>) -> Vec<Value> {
    match raw {
        Some(Value::Array(items)) => items
            .iter()
            .filter(|item| item.is_string())
            .cloned()
            .collect(),
        _ => Vec::new(),
    }
}

/// `undefined` or a JSON number. `null` is rejected, matching `typeof value === "number"`.
fn is_optional_number(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Number(_)))
}
