//! `customProviders` sanitizing (`parseCustomProviders` / `parseCustomProviderHeaders`).

use serde_json::{Value, json};

use crate::headers::{custom_provider_header_problem, is_custom_provider_auth_scheme};
use crate::js::{Obj, js_trim, string_value};
use crate::parse::custom_provider_id;

/// `parseCustomProviderHeaders`: drop malformed entries and any entry that makes the list invalid.
fn parse_custom_provider_headers(
    raw_headers: Option<&Value>,
    auth_scheme: Option<&Value>,
) -> Vec<Value> {
    let Some(Value::Array(raw_headers)) = raw_headers else {
        return Vec::new();
    };
    let mut accepted = Value::Array(Vec::new());
    for raw_header in raw_headers {
        let Value::Object(candidate) = raw_header else {
            continue;
        };
        let (Some(name), Some(value)) = (
            string_value(candidate.get("name")),
            string_value(candidate.get("value")),
        ) else {
            continue;
        };
        let mut header = json!({ "name": js_trim(name), "value": js_trim(value) });
        if let (Some(Value::Bool(secret)), Some(map)) =
            (candidate.get("secret"), header.as_object_mut())
        {
            map.insert("secret".into(), Value::Bool(*secret));
        }
        if let Value::Array(list) = &mut accepted {
            list.push(header);
        }
        if custom_provider_header_problem(Some(&accepted), auth_scheme).is_some()
            && let Value::Array(list) = &mut accepted
        {
            list.pop();
        }
    }
    match accepted {
        Value::Array(list) => list,
        _ => Vec::new(),
    }
}

/// `models`: trimmed strings, own `<providerId>/` prefix stripped, de-duplicated, empties dropped.
fn parse_models(raw: Option<&Value>, provider_id: &str) -> Vec<Value> {
    let Some(Value::Array(raw)) = raw else {
        return Vec::new();
    };
    let prefix = format!("{provider_id}/");
    let mut seen: Vec<String> = Vec::new();
    for entry in raw {
        let Value::String(model) = entry else {
            continue;
        };
        let trimmed = js_trim(model);
        let stripped = trimmed.strip_prefix(prefix.as_str()).unwrap_or(trimmed);
        if !stripped.is_empty() && !seen.iter().any(|m| m == stripped) {
            seen.push(stripped.to_string());
        }
    }
    seen.into_iter().map(Value::String).collect()
}

/// `parseCustomProviders`: keep entries with a non-empty `name` and `url`, sanitizing the rest.
pub fn parse_custom_providers(raw_providers: Option<&Value>) -> Vec<Value> {
    let Some(Value::Array(raw_providers)) = raw_providers else {
        return Vec::new();
    };
    let mut parsed = Vec::new();
    for raw_provider in raw_providers {
        let Value::Object(candidate) = raw_provider else {
            continue;
        };
        let name = js_trim(string_value(candidate.get("name")).unwrap_or(""));
        let url = js_trim(string_value(candidate.get("url")).unwrap_or(""));
        if name.is_empty() || url.is_empty() {
            continue;
        }
        let provider_id = custom_provider_id(name);
        let models = parse_models(candidate.get("models"), &provider_id);
        let api_key = string_value(candidate.get("apiKey"))
            .map(js_trim)
            .filter(|k| !k.is_empty());
        let auth_scheme = candidate
            .get("authScheme")
            .filter(|v| is_custom_provider_auth_scheme(Some(v)));
        let headers = parse_custom_provider_headers(candidate.get("headers"), auth_scheme);

        let mut entry = Obj::new();
        entry.insert("name".into(), json!(name));
        entry.insert("url".into(), json!(url));
        if let Some(key) = api_key {
            entry.insert("apiKey".into(), json!(key));
        }
        if let Some(scheme) = auth_scheme {
            entry.insert("authScheme".into(), scheme.clone());
        }
        if !headers.is_empty() {
            entry.insert("headers".into(), Value::Array(headers));
        }
        entry.insert("models".into(), Value::Array(models));
        parsed.push(Value::Object(entry));
    }
    parsed
}
