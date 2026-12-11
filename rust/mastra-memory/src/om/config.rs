use std::collections::HashSet;
use std::sync::OnceLock;

use serde_json::{Value, json};

pub const MIN_OBSERVATION_THRESHOLD: f64 = 2001.0;
const DEFAULT_OBSERVATION_THRESHOLD: f64 = 30_000.0;
const DEFAULT_REFLECTION_THRESHOLD: f64 = 40_000.0;
pub const MASTRA_GATEWAY_PROVIDER: &str = "mastra-gateway";
const MASTRA_GATEWAY_PREFIX: &str = "mastra/";
const MASTRACODE_CUSTOM_PREFIX: &str = "mastracode/";
const KIMI_CODING_CREDENTIAL_ID: &str = "kimi-for-coding";

const OBJECT_PROTOTYPE_KEYS: [&str; 12] = [
    "constructor",
    "__defineGetter__",
    "__defineSetter__",
    "hasOwnProperty",
    "__lookupGetter__",
    "__lookupSetter__",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "valueOf",
    "__proto__",
    "toLocaleString",
];

pub fn default_om_model_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| match std::env::var_os("DEFAULT_OM_MODEL_ID") {
        Some(value) => value.to_string_lossy().into_owned(),
        None => "google/gemini-3.5-flash".to_owned(),
    })
}

fn render_prototype_member(key: &str) -> String {
    match key {
        "constructor" => "function Object() { [native code] }".to_owned(),
        "__proto__" => "[object Object]".to_owned(),
        other => format!("function {other}() {{ [native code] }}"),
    }
}

fn auto_pick(provider: &str) -> Option<String> {
    let table_entry = match provider {
        "google" => Some(default_om_model_id()),
        "anthropic" => Some("anthropic/claude-haiku-4-5"),
        "openai" | "openai-codex" => Some("openai/gpt-6-luna"),
        "deepseek" => Some("deepseek/deepseek-v4-flash"),
        _ => None,
    };
    match table_entry {
        Some(entry) => (!entry.is_empty()).then(|| entry.to_owned()),
        None => OBJECT_PROTOTYPE_KEYS
            .iter()
            .find(|key| **key == provider)
            .map(|key| render_prototype_member(key)),
    }
}

fn resolve_auto_model_id(main: Option<&str>, google_usable: bool) -> Option<String> {
    if google_usable && let Some(google) = auto_pick("google") {
        return Some(google);
    }
    let main = main.filter(|m| !m.is_empty())?;
    let prefix = if main.starts_with(MASTRA_GATEWAY_PREFIX) {
        MASTRA_GATEWAY_PREFIX
    } else {
        ""
    };
    let provider = main[prefix.len()..].split('/').next().unwrap_or("");
    Some(match auto_pick(provider) {
        Some(pick) => format!("{prefix}{pick}"),
        None => main.to_owned(),
    })
}

pub fn resolve_auto_om_model_id(current: Option<&str>, available: &HashSet<String>) -> String {
    let google_usable = available.contains("google");
    let Some(current) = current.filter(|c| !c.is_empty()) else {
        return default_om_model_id().to_owned();
    };
    let memory = current
        .strip_prefix(MASTRACODE_CUSTOM_PREFIX)
        .unwrap_or(current);
    match resolve_auto_model_id(Some(memory), google_usable) {
        Some(picked) if picked != memory => picked,
        _ => current.to_owned(),
    }
}

pub fn model_provider(model_id: &str) -> &str {
    let stripped = model_id
        .strip_prefix(MASTRACODE_CUSTOM_PREFIX)
        .unwrap_or(model_id);
    let stripped = stripped
        .strip_prefix(MASTRA_GATEWAY_PREFIX)
        .unwrap_or(stripped);
    stripped.split('/').next().unwrap_or("")
}

pub fn auth_provider_id(provider: &str) -> &str {
    match provider {
        "mastra" => MASTRA_GATEWAY_PROVIDER,
        "openai" => "openai-codex",
        "kimi-code-plan-cn" => KIMI_CODING_CREDENTIAL_ID,
        other => other,
    }
}

pub fn js_round(n: f64) -> f64 {
    let floor = n.floor();
    if n - floor >= 0.5 { floor + 1.0 } else { floor }
}

pub fn js_number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        json!(n as i64)
    } else {
        serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct StoredOmRecord {
    pub observer_model_id: Option<String>,
    pub reflector_model_id: Option<String>,
    pub observation_threshold: Option<f64>,
    pub reflection_threshold: Option<f64>,
    pub observe_attachments: Option<Value>,
}

impl StoredOmRecord {
    pub fn from_json(record: Option<&Value>) -> Self {
        let field = |key: &str| record.and_then(|r| r.get(key)).filter(|v| !v.is_null());
        Self {
            observer_model_id: field("observerModelId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            reflector_model_id: field("reflectorModelId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            observation_threshold: field("observationThreshold").and_then(Value::as_f64),
            reflection_threshold: field("reflectionThreshold").and_then(Value::as_f64),
            observe_attachments: field("observeAttachments").cloned(),
        }
    }
}

fn role_config(
    model: &str,
    effective: &str,
    auto_source: &str,
    available: &HashSet<String>,
) -> Value {
    let provider_ok = available.contains(model_provider(effective))
        || (effective.starts_with(MASTRA_GATEWAY_PREFIX)
            && available.contains(MASTRA_GATEWAY_PROVIDER));
    json!({
        "model": model,
        "effectiveModelId": effective,
        "effectiveModelSource": if model == "auto" { auto_source } else { "explicit" },
        "providerStatus": if provider_ok { "available" } else { "unavailable" },
    })
}

pub fn read_stored_om_config(
    record: &StoredOmRecord,
    current_model_id: Option<&str>,
    auto_source: &str,
    available: &HashSet<String>,
) -> Value {
    let auto_id = resolve_auto_om_model_id(current_model_id, available);
    let observer_id = record
        .observer_model_id
        .clone()
        .unwrap_or_else(|| auto_id.clone());
    let reflector_id = record
        .reflector_model_id
        .clone()
        .unwrap_or_else(|| auto_id.clone());
    let observation = record
        .observation_threshold
        .unwrap_or(DEFAULT_OBSERVATION_THRESHOLD)
        .max(MIN_OBSERVATION_THRESHOLD);
    json!({
        "observer": role_config(record.observer_model_id.as_deref().unwrap_or("auto"), &observer_id, auto_source, available),
        "reflector": role_config(record.reflector_model_id.as_deref().unwrap_or("auto"), &reflector_id, auto_source, available),
        "observerModelId": observer_id,
        "reflectorModelId": reflector_id,
        "observationThreshold": js_number(observation),
        "reflectionThreshold": js_number(record.reflection_threshold.unwrap_or(DEFAULT_REFLECTION_THRESHOLD)),
        "observeAttachments": record.observe_attachments.clone().unwrap_or_else(|| json!("auto")),
    })
}
