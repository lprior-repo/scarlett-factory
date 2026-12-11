//! models.dev registry transform: `ModelsDevGateway.fetchProviders` in `@mastra/core`.
//! Pure over the parsed `https://models.dev/api.json` body; the HTTP fetch lives in the shell.

use serde_json::{Map, Value};

use crate::provider_merge::is_truthy;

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

/// Keys `in PROVIDER_OVERRIDES` reports true for through `Object.prototype`.
const OBJECT_PROTOTYPE_KEYS: [&str; 12] = [
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
    "__proto__",
    "constructor",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "toString",
    "valueOf",
];

const GATEWAY_ID: &str = "models.dev";
const NPM_OPENAI_COMPATIBLE: &str = "@ai-sdk/openai-compatible";
const NPM_GATEWAY: &str = "@ai-sdk/gateway";

/// `PROVIDER_OVERRIDES`: only the fields the transform reads.
struct ProviderOverride {
    url: Option<&'static str>,
    api_key_env_var: Option<&'static [&'static str]>,
    npm: Option<&'static str>,
}

fn provider_override(provider_id: &str) -> Option<ProviderOverride> {
    Some(match provider_id {
        "google" => ProviderOverride {
            url: None,
            api_key_env_var: Some(&["GOOGLE_API_KEY", "GOOGLE_GENERATIVE_AI_API_KEY"]),
            npm: None,
        },
        "mistral" => ProviderOverride {
            url: Some("https://api.mistral.ai/v1"),
            api_key_env_var: None,
            npm: None,
        },
        "groq" => ProviderOverride {
            url: Some("https://api.groq.com/openai/v1"),
            api_key_env_var: None,
            npm: None,
        },
        "moonshotai" => ProviderOverride {
            url: Some("https://api.moonshot.ai/anthropic/v1"),
            api_key_env_var: None,
            npm: Some("@ai-sdk/anthropic"),
        },
        "moonshotai-cn" => ProviderOverride {
            url: Some("https://api.moonshot.cn/anthropic/v1"),
            api_key_env_var: None,
            npm: Some("@ai-sdk/anthropic"),
        },
        _ => return None,
    })
}

/// The per-gateway maps `fetchProviders` fills; the shell wraps them in a `GatewayFetch`.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ModelsDevCatalog {
    pub providers: Map<String, Value>,
    pub attachment: Map<String, Value>,
    pub temperature: Map<String, Value>,
    pub structured_output: Map<String, Value>,
    pub reasoning: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelsDevError {
    /// `Object.entries(null)` throws in the original, failing the whole fetch.
    NullBody,
}

impl std::fmt::Display for ModelsDevError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NullBody => write!(f, "models.dev response body is null"),
        }
    }
}

impl std::error::Error for ModelsDevError {}

/// `Object.entries` over a JSON value. Objects and arrays yield members; a string yields one
/// non-object entry per UTF-16 code unit; other primitives yield nothing. Non-object entries
/// carry `None`, since property reads on them are `undefined` in the original.
fn js_entries(value: &Value) -> Vec<(String, Option<&Value>)> {
    match value {
        Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), Some(v))).collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), Some(item)))
            .collect(),
        Value::String(text) => (0..text.encode_utf16().count())
            .map(|index| (index.to_string(), None))
            .collect(),
        _ => Vec::new(),
    }
}

/// `info?.key` for a value that may be absent or not an object.
fn field<'a>(info: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    info.and_then(Value::as_object).and_then(|map| map.get(key))
}

/// Transform a parsed models.dev body into the registry maps.
pub fn models_dev_catalog(data: &Value) -> Result<ModelsDevCatalog, ModelsDevError> {
    if data.is_null() {
        return Err(ModelsDevError::NullBody);
    }
    let mut catalog = ModelsDevCatalog::default();
    for (provider_id, provider_info) in js_entries(data) {
        if EXCLUDED_PROVIDERS.contains(&provider_id.as_str()) {
            continue;
        }
        let Some(info) = provider_info.and_then(Value::as_object) else {
            continue;
        };
        let Some(models) = info.get("models").filter(|models| is_truthy(models)) else {
            continue;
        };
        let entries = js_entries(models);
        let override_for = provider_override(&provider_id);
        let npm = info.get("npm");
        let is_openai_compatible = matches!(
            npm.and_then(Value::as_str),
            Some(NPM_OPENAI_COMPATIBLE | NPM_GATEWAY)
        ) || override_for.is_some()
            || OBJECT_PROTOTYPE_KEYS.contains(&provider_id.as_str());
        let has_installed_package =
            PROVIDERS_WITH_INSTALLED_PACKAGES.contains(&provider_id.as_str());
        let has_api_and_env = info.get("api").is_some_and(is_truthy)
            && info
                .get("env")
                .and_then(Value::as_array)
                .is_some_and(|env| !env.is_empty());
        if !(is_openai_compatible || has_installed_package || has_api_and_env) {
            continue;
        }
        let url = match override_for.as_ref().and_then(|o| o.url) {
            Some(url) => Some(Value::String(url.to_owned())),
            None => info.get("api").cloned(),
        };
        if !has_installed_package && !url.as_ref().is_some_and(is_truthy) {
            continue;
        }
        let config = provider_config(
            &provider_id,
            info,
            &entries,
            override_for.as_ref(),
            has_installed_package,
            url,
            &mut catalog,
        );
        catalog.providers.insert(provider_id, Value::Object(config));
    }
    Ok(catalog)
}

/// Builds one provider's config and records its capability lists into `catalog`.
fn provider_config(
    provider_id: &str,
    info: &Map<String, Value>,
    entries: &[(String, Option<&Value>)],
    override_for: Option<&ProviderOverride>,
    has_installed_package: bool,
    url: Option<Value>,
    catalog: &mut ModelsDevCatalog,
) -> Map<String, Value> {
    let mut model_ids: Vec<String> = entries.iter().map(|(id, _)| id.clone()).collect();
    model_ids.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));

    let mut release_dates = Map::new();
    let mut deprecated = Vec::new();
    let mut attachment = Vec::new();
    let mut temperature = Vec::new();
    let mut structured = Vec::new();
    let mut reasoning = Map::new();
    let mut model_overrides = Map::new();
    for (model_id, model_info) in entries {
        let release_date = field(*model_info, "release_date").and_then(Value::as_str);
        if let Some(date) = release_date.filter(|date| !date.is_empty()) {
            release_dates.insert(model_id.clone(), Value::String(date.to_owned()));
        }
        let flag = |key: &str| field(*model_info, key) == Some(&Value::Bool(true));
        if field(*model_info, "status") == Some(&Value::String("deprecated".to_owned())) {
            deprecated.push(model_id.clone());
        }
        if flag("attachment") {
            attachment.push(model_id.clone());
        }
        if flag("temperature") {
            temperature.push(model_id.clone());
        }
        if flag("structured_output") {
            structured.push(model_id.clone());
        }
        let options = parse_reasoning_options(field(*model_info, "reasoning_options"));
        if !options.is_empty() {
            reasoning.insert(model_id.clone(), Value::Array(options));
        }
        if let Some(ov) = field(*model_info, "provider").and_then(Value::as_object) {
            let has = |key: &str| ov.get(key).is_some_and(is_truthy);
            if has("api") || has("shape") || has("npm") {
                let mut entry = Map::new();
                for key in ["api", "shape", "npm"] {
                    if let Some(value) = ov.get(key) {
                        entry.insert(key.to_owned(), value.clone());
                    }
                }
                model_overrides.insert(model_id.clone(), Value::Object(entry));
            }
        }
    }

    let mut config = Map::new();
    if let Some(url) = url {
        config.insert("url".to_owned(), url);
    }
    config.insert(
        "apiKeyEnvVar".to_owned(),
        api_key_env_var(provider_id, info, override_for),
    );
    if !has_installed_package {
        config.insert(
            "apiKeyHeader".to_owned(),
            Value::String("Authorization".to_owned()),
        );
    }
    config.insert("name".to_owned(), name_for(provider_id, info));
    config.insert("models".to_owned(), string_array(model_ids));
    if !release_dates.is_empty() {
        config.insert("modelReleaseDates".to_owned(), Value::Object(release_dates));
    }
    if let Some(doc) = info.get("doc") {
        config.insert("docUrl".to_owned(), doc.clone());
    }
    config.insert("gateway".to_owned(), Value::String(GATEWAY_ID.to_owned()));
    if let Some(npm) = npm_for(info, override_for) {
        config.insert("npm".to_owned(), npm);
    }
    if !model_overrides.is_empty() {
        config.insert("modelOverrides".to_owned(), Value::Object(model_overrides));
    }
    if !deprecated.is_empty() {
        deprecated.sort_by(|a: &String, b: &String| a.encode_utf16().cmp(b.encode_utf16()));
        config.insert("deprecatedModels".to_owned(), string_array(deprecated));
    }

    if !attachment.is_empty() {
        catalog
            .attachment
            .insert(provider_id.to_owned(), string_array(sorted(attachment)));
    }
    if !temperature.is_empty() {
        catalog
            .temperature
            .insert(provider_id.to_owned(), string_array(sorted(temperature)));
    }
    if !structured.is_empty() {
        catalog
            .structured_output
            .insert(provider_id.to_owned(), string_array(sorted(structured)));
    }
    if !reasoning.is_empty() {
        catalog
            .reasoning
            .insert(provider_id.to_owned(), Value::Object(reasoning));
    }
    config
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    ids
}

fn string_array(ids: Vec<String>) -> Value {
    Value::Array(ids.into_iter().map(Value::String).collect())
}

/// `PROVIDER_OVERRIDES[id]?.apiKeyEnvVar || selectApiKeyEnvVar({ envVars, providerId })`.
fn api_key_env_var(
    provider_id: &str,
    info: &Map<String, Value>,
    override_for: Option<&ProviderOverride>,
) -> Value {
    if let Some(names) = override_for.and_then(|o| o.api_key_env_var) {
        return string_array(names.iter().map(|name| (*name).to_owned()).collect());
    }
    let fallback = format!("{}_API_KEY", provider_id.to_uppercase().replace('-', "_"));
    let env: Vec<&str> = info
        .get("env")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Some(first) = env.first().copied() else {
        return Value::String(fallback);
    };
    for suffix in ["_API_TOKEN", "_API_KEY", "_TOKEN", "_KEY", "_PAT"] {
        if let Some(found) = env.iter().find(|name| name.ends_with(suffix)) {
            return Value::String((*found).to_owned());
        }
    }
    Value::String(if first.is_empty() {
        fallback
    } else {
        first.to_owned()
    })
}

/// `providerInfo.name || capitalize(providerId)`.
fn name_for(provider_id: &str, info: &Map<String, Value>) -> Value {
    match info.get("name") {
        Some(name) if is_truthy(name) => name.clone(),
        _ => {
            let mut chars = provider_id.chars();
            let head: String = chars
                .next()
                .map(|c| c.to_uppercase().collect())
                .unwrap_or_default();
            Value::String(format!("{head}{}", chars.as_str()))
        }
    }
}

/// `PROVIDER_OVERRIDES[id]?.npm || (info.npm && not compat/gateway ? info.npm : undefined)`.
/// A falsy `info.npm` passes through unchanged, as the original's `&&` yields it.
fn npm_for(info: &Map<String, Value>, override_for: Option<&ProviderOverride>) -> Option<Value> {
    if let Some(npm) = override_for.and_then(|o| o.npm) {
        return Some(Value::String(npm.to_owned()));
    }
    let npm = info.get("npm")?;
    if !is_truthy(npm) {
        return Some(npm.clone());
    }
    match npm.as_str() {
        Some(NPM_OPENAI_COMPATIBLE | NPM_GATEWAY) => None,
        _ => Some(npm.clone()),
    }
}

/// `parseReasoningOptions`: a non-array yields nothing, invalid entries are dropped.
fn parse_reasoning_options(raw: Option<&Value>) -> Vec<Value> {
    raw.and_then(Value::as_array)
        .map(|items| items.iter().filter_map(reasoning_option).collect())
        .unwrap_or_default()
}

/// `toReasoningOption`: validates one entry and returns its canonical form.
fn reasoning_option(raw: &Value) -> Option<Value> {
    let object = raw.as_object()?;
    let kind = object.get("type")?.as_str()?;
    let mut option = Map::new();
    option.insert("type".to_owned(), Value::String(kind.to_owned()));
    match kind {
        "toggle" => {}
        "effort" => {
            let values: Vec<Value> = object
                .get("values")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter(|item| item.is_string())
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if values.is_empty() {
                return None;
            }
            option.insert("values".to_owned(), Value::Array(values));
        }
        "budget_tokens" => {
            for key in ["min", "max"] {
                match object.get(key) {
                    None => {}
                    Some(value) if value.is_number() => {
                        option.insert(key.to_owned(), value.clone());
                    }
                    Some(_) => return None,
                }
            }
        }
        _ => return None,
    }
    Some(Value::Object(option))
}
