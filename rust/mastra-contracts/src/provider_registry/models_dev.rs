//! models.dev gateway `fetchProviders` transform (netlify-BT7R5zDf.js:53835-53990).

use super::api_key_env::select_api_key_env_var;
use super::js::{capitalize_first, js_length, truthy};
use super::model_fields::{
    ModelEntries, is_deprecated, is_true, model_entries, model_overrides, reasoning_by_model,
    release_dates, sorted_ids,
};
use super::{Capabilities, Gateway, TransformError};
use crate::js_json::ordered_entries;
use serde_json::{Map, Value, json};

const GATEWAY_ID: &str = "models.dev";
const EXCLUDED_PROVIDERS: [&str; 1] = ["github-copilot"];
const PROVIDERS_WITH_INSTALLED_PACKAGES: [&str; 13] = [
    "anthropic",
    "cerebras",
    "deepinfra",
    "deepseek",
    "google",
    "groq",
    "mistral",
    "openai",
    "openrouter",
    "perplexity",
    "togetherai",
    "vercel",
    "xai",
];
/// Names that `in` finds on every plain object, so `normalizedId in PROVIDER_OVERRIDES` is true for them.
const OBJECT_PROTOTYPE_KEYS: [&str; 12] = [
    "constructor",
    "toString",
    "valueOf",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "__proto__",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
];
const OPENAI_COMPATIBLE: &str = "@ai-sdk/openai-compatible";
const AI_SDK_GATEWAY: &str = "@ai-sdk/gateway";
const ANTHROPIC_NPM: &str = "@ai-sdk/anthropic";

/// `PROVIDER_OVERRIDES`. Only these five IDs exist; any other lookup (including `in` on prototype names) finds nothing.
struct Override {
    url: Option<&'static str>,
    api_key_env_var: Option<&'static [&'static str]>,
    npm: Option<&'static str>,
}

fn override_for(provider_id: &str) -> Option<Override> {
    match provider_id {
        "google" => Some(Override {
            url: None,
            api_key_env_var: Some(&["GOOGLE_API_KEY", "GOOGLE_GENERATIVE_AI_API_KEY"]),
            npm: None,
        }),
        "mistral" => Some(Override {
            url: Some("https://api.mistral.ai/v1"),
            api_key_env_var: None,
            npm: None,
        }),
        "groq" => Some(Override {
            url: Some("https://api.groq.com/openai/v1"),
            api_key_env_var: None,
            npm: None,
        }),
        "moonshotai" => Some(Override {
            url: Some("https://api.moonshot.ai/anthropic/v1"),
            api_key_env_var: None,
            npm: Some(ANTHROPIC_NPM),
        }),
        "moonshotai-cn" => Some(Override {
            url: Some("https://api.moonshot.cn/anthropic/v1"),
            api_key_env_var: None,
            npm: Some(ANTHROPIC_NPM),
        }),
        _ => None,
    }
}

fn is_str(value: Option<&Value>, expected: &str) -> bool {
    matches!(value, Some(Value::String(text)) if text == expected)
}

/// `Object.entries(data)`. `null` throws; scalars and strings yield providers that are all skipped as non-objects.
fn top_level_entries(data: &Value) -> Result<Vec<(String, &Value)>, TransformError> {
    match data {
        Value::Object(map) => Ok(ordered_entries(map)
            .into_iter()
            .map(|(id, info)| (id.clone(), info))
            .collect()),
        Value::Array(items) => Ok(items
            .iter()
            .enumerate()
            .map(|(index, info)| (index.to_string(), info))
            .collect()),
        Value::Null => Err(TransformError("models.dev response is null")),
        Value::Bool(_) | Value::Number(_) | Value::String(_) => Ok(Vec::new()),
    }
}

/// The models.dev gateway's `fetchProviders()` over a parsed `api.json` payload.
pub fn fetch_providers(data: &Value) -> Result<Gateway, TransformError> {
    let mut gateway = Gateway {
        id: GATEWAY_ID,
        providers: Vec::new(),
        capabilities: Capabilities::default(),
    };
    for (provider_id, info) in top_level_entries(data)? {
        if EXCLUDED_PROVIDERS.contains(&provider_id.as_str()) {
            continue;
        }
        let Value::Object(info) = info else {
            continue;
        };
        let Some(models) = info.get("models").filter(|models| truthy(Some(*models))) else {
            continue;
        };
        let overrides = override_for(&provider_id);
        let npm = info.get("npm");
        let in_overrides =
            overrides.is_some() || OBJECT_PROTOTYPE_KEYS.contains(&provider_id.as_str());
        let installed = PROVIDERS_WITH_INSTALLED_PACKAGES.contains(&provider_id.as_str());
        let has_api_and_env = truthy(info.get("api"))
            && truthy(info.get("env"))
            && info
                .get("env")
                .and_then(js_length)
                .is_some_and(|len| len > 0.0);
        let open_ai_compatible =
            is_str(npm, OPENAI_COMPATIBLE) || is_str(npm, AI_SDK_GATEWAY) || in_overrides;
        if !(open_ai_compatible || installed || has_api_and_env) {
            continue;
        }
        let entries = model_entries(models)?;
        let url = match overrides.as_ref().and_then(|o| o.url) {
            Some(url) => Some(json!(url)),
            None => info.get("api").cloned(),
        };
        if !installed && !truthy(url.as_ref()) {
            continue;
        }
        let config = provider_config(
            &provider_id,
            info,
            overrides.as_ref(),
            installed,
            url,
            &entries,
        )?;
        // `providerConfigs["__proto__"] = …` and the capability assignments set the prototype, not an own key,
        // so the original's JSON output never contains this provider.
        if provider_id == "__proto__" {
            continue;
        }
        record_capabilities(&provider_id, &entries, &mut gateway.capabilities);
        gateway.providers.push((provider_id, config));
    }
    Ok(gateway)
}

/// The `providerConfigs[normalizedId]` literal. Keys are inserted in the original's order; `undefined` fields are omitted.
fn provider_config(
    provider_id: &str,
    info: &Map<String, Value>,
    overrides: Option<&Override>,
    installed: bool,
    url: Option<Value>,
    entries: &ModelEntries,
) -> Result<Map<String, Value>, TransformError> {
    let mut config = Map::new();
    if let Some(url) = url {
        config.insert("url".to_owned(), url);
    }
    let api_key_env_var = match overrides.and_then(|o| o.api_key_env_var) {
        Some(vars) => json!(vars),
        None => json!(select_api_key_env_var(info.get("env"), provider_id)?),
    };
    config.insert("apiKeyEnvVar".to_owned(), api_key_env_var);
    if !installed {
        config.insert("apiKeyHeader".to_owned(), json!("Authorization"));
    }
    let name = info
        .get("name")
        .filter(|name| truthy(Some(*name)))
        .cloned()
        .unwrap_or_else(|| json!(capitalize_first(provider_id)));
    config.insert("name".to_owned(), name);
    config.insert("models".to_owned(), json!(sorted_ids(entries, |_| true)));
    let release = release_dates(entries);
    if !release.is_empty() {
        config.insert("modelReleaseDates".to_owned(), Value::Object(release));
    }
    if let Some(doc) = info.get("doc") {
        config.insert("docUrl".to_owned(), doc.clone());
    }
    config.insert("gateway".to_owned(), json!(GATEWAY_ID));
    let npm = match overrides.and_then(|o| o.npm) {
        Some(npm) => Some(json!(npm)),
        None => info
            .get("npm")
            .filter(|npm| {
                truthy(Some(*npm))
                    && !is_str(Some(*npm), OPENAI_COMPATIBLE)
                    && !is_str(Some(*npm), AI_SDK_GATEWAY)
            })
            .cloned(),
    };
    if let Some(npm) = npm {
        config.insert("npm".to_owned(), npm);
    }
    let model_overrides = model_overrides(entries);
    if !model_overrides.is_empty() {
        config.insert("modelOverrides".to_owned(), Value::Object(model_overrides));
    }
    let deprecated = sorted_ids(entries, is_deprecated);
    if !deprecated.is_empty() {
        config.insert("deprecatedModels".to_owned(), json!(deprecated));
    }
    Ok(config)
}

/// Capability lists for a kept provider. Each map only gains an entry when its list is non-empty.
fn record_capabilities(provider_id: &str, entries: &ModelEntries, caps: &mut Capabilities) {
    insert_list(
        &mut caps.attachment,
        provider_id,
        sorted_ids(entries, |info| is_true(info, "attachment")),
    );
    insert_list(
        &mut caps.temperature,
        provider_id,
        sorted_ids(entries, |info| is_true(info, "temperature")),
    );
    insert_list(
        &mut caps.structured_output,
        provider_id,
        sorted_ids(entries, |info| is_true(info, "structured_output")),
    );
    let reasoning = reasoning_by_model(entries);
    if !reasoning.is_empty() {
        caps.reasoning
            .insert(provider_id.to_owned(), Value::Object(reasoning));
    }
}

fn insert_list(target: &mut Map<String, Value>, provider_id: &str, ids: Vec<String>) {
    if !ids.is_empty() {
        target.insert(provider_id.to_owned(), json!(ids));
    }
}
