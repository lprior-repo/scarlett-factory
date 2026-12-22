use serde_json::{Value, json};

use crate::settings::defaults::{
    DEFAULT_PREVIEW_LINES, GITHUB_POLL_INTERVAL_DEFAULT_MS, GITHUB_POLL_INTERVAL_MAX_MS,
    GITHUB_POLL_INTERVAL_MIN_MS, PREVIEW_LINES_MAX, THINKING_LEVEL_VALUES,
    WEB_SEARCH_PROVIDER_VALUES, default_section, default_value,
};
use crate::settings::js::{
    Obj, entries, field, finite_number, is_object_like, js_trim, string_value,
};
use crate::settings::packs::{
    prune_unknown_mode_pack_fallbacks, prune_unknown_pack_account_preferences,
};

fn is_thinking_level(value: Option<&Value>) -> bool {
    matches!(string_value(value), Some(v) if THINKING_LEVEL_VALUES.contains(&v))
}

fn bool_or(value: Option<&Value>, default: Value) -> Value {
    match value {
        Some(Value::Bool(b)) => Value::Bool(*b),
        _ => default,
    }
}

fn parse_web_search_provider_with_default(value: Option<&Value>, default: Value) -> Value {
    match string_value(value) {
        Some(v) if WEB_SEARCH_PROVIDER_VALUES.contains(&v) => Value::String(v.to_string()),
        _ => default,
    }
}

pub fn parse_web_search_provider(value: Option<&Value>) -> Value {
    parse_web_search_provider_with_default(value, default_value("preferences", "webSearchProvider"))
}

fn parse_thinking_level_with_default(value: Option<&Value>, default: Value) -> Value {
    if is_thinking_level(value) {
        value.cloned().unwrap_or(default)
    } else {
        default
    }
}

pub fn parse_thinking_level(value: Option<&Value>) -> Value {
    parse_thinking_level_with_default(value, default_value("preferences", "thinkingLevel"))
}

pub fn parse_mode_thinking_defaults(value: Option<&Value>) -> Obj {
    let mut result = Obj::new();
    if let Some(v) = value.filter(|v| is_object_like(Some(v))) {
        for (mode, level) in entries(v) {
            if is_thinking_level(Some(&level)) {
                result.insert(mode, level);
            }
        }
    }
    result
}

pub fn parse_mode_pack_overrides(value: Option<&Value>) -> Obj {
    let mut result = Obj::new();
    let Some(v) = value.filter(|v| is_object_like(Some(v))) else {
        return result;
    };
    for (pack_id, overrides) in entries(v) {
        if !is_object_like(Some(&overrides)) {
            continue;
        }
        let parsed: Obj = entries(&overrides)
            .into_iter()
            .filter(|(_, m)| matches!(m, Value::String(s) if !s.is_empty()))
            .collect();
        if !parsed.is_empty() {
            result.insert(pack_id, Value::Object(parsed));
        }
    }
    result
}

fn parse_pack_fallbacks(value: Option<&Value>) -> Obj {
    let mut result = Obj::new();
    if let Some(v) = value.filter(|v| is_object_like(Some(v))) {
        for (pack_id, fallback) in entries(v) {
            if matches!(&fallback, Value::String(s) if !s.is_empty()) {
                result.insert(pack_id, fallback);
            }
        }
    }
    result
}

pub fn load_pack_fallbacks(value: Option<&Value>, custom_model_packs: &[Value]) -> Obj {
    prune_unknown_mode_pack_fallbacks(&parse_pack_fallbacks(value), custom_model_packs)
}

fn parse_pack_account_preferences(value: Option<&Value>) -> Obj {
    let mut result = Obj::new();
    let Some(v) = value.filter(|v| is_object_like(Some(v))) else {
        return result;
    };
    for (pack_id, model_preferences) in entries(v) {
        if !is_object_like(Some(&model_preferences)) {
            continue;
        }
        let parsed: Obj = entries(&model_preferences)
            .into_iter()
            .filter(|(model, account)| {
                !model.is_empty() && matches!(account, Value::String(s) if !s.is_empty())
            })
            .collect();
        if !parsed.is_empty() {
            result.insert(pack_id, Value::Object(parsed));
        }
    }
    result
}

pub fn load_pack_account_preferences(
    value: Option<&Value>,
    custom_model_packs: &[Value],
    mode_pack_overrides: &Obj,
) -> Obj {
    prune_unknown_pack_account_preferences(
        &parse_pack_account_preferences(value),
        custom_model_packs,
        mode_pack_overrides,
    )
}

pub fn parse_preview_lines(raw: Option<&Value>) -> Value {
    let value = finite_number(field(raw, "previewLines"))
        .or_else(|| finite_number(field(raw, "quietModeMaxToolPreviewLines")))
        .unwrap_or(DEFAULT_PREVIEW_LINES as f64);
    let clamped = value.floor().clamp(0.0, PREVIEW_LINES_MAX as f64);
    json!(clamped as i64)
}

pub fn parse_preferences(raw_preferences: Option<&Value>) -> Obj {
    let raw = raw_preferences.filter(|v| is_object_like(Some(v)));
    let mut out = default_section("preferences");
    let thinking_default = out.get("thinkingLevel").cloned().unwrap_or(Value::Null);
    let subagents_default = out.get("subagentsEnabled").cloned().unwrap_or(Value::Null);
    let web_search_default = out.get("webSearchProvider").cloned().unwrap_or(Value::Null);
    crate::settings::js::spread_into(&mut out, raw);
    let raw_bool = |key: &str| field(raw, key);
    out.insert(
        "thinkingLevel".into(),
        parse_thinking_level_with_default(raw_bool("thinkingLevel"), thinking_default),
    );
    out.insert(
        "subagentsEnabled".into(),
        bool_or(raw_bool("subagentsEnabled"), subagents_default),
    );
    out.insert("previewLines".into(), parse_preview_lines(raw));
    out.insert(
        "webSearchProvider".into(),
        parse_web_search_provider_with_default(raw_bool("webSearchProvider"), web_search_default),
    );
    out.insert(
        "mouseDialogs".into(),
        Value::Bool(field(raw, "mouseDialogs") == Some(&Value::Bool(true))),
    );
    out.insert(
        "mouseInput".into(),
        Value::Bool(field(raw, "mouseInput") == Some(&Value::Bool(true))),
    );
    out
}

pub fn parse_github_poll_interval_ms(value: Option<&Value>) -> Value {
    let Some(v) = finite_number(value) else {
        return json!(GITHUB_POLL_INTERVAL_DEFAULT_MS);
    };
    let floored = v.floor();
    if floored < GITHUB_POLL_INTERVAL_MIN_MS as f64 {
        return json!(GITHUB_POLL_INTERVAL_DEFAULT_MS);
    }
    json!(floored.min(GITHUB_POLL_INTERVAL_MAX_MS as f64) as i64)
}

pub fn parse_background_tool_settings(raw: Option<&Value>) -> Obj {
    let raw = raw.filter(|v| is_object_like(Some(v)));
    let mut out = Obj::new();
    out.insert(
        "enabled".into(),
        bool_or(
            field(raw, "enabled"),
            default_value("backgroundTools", "enabled"),
        ),
    );
    out
}

pub fn parse_signal_settings(raw_signals: Option<&Value>) -> Obj {
    let raw = raw_signals.filter(|v| is_object_like(Some(v)));
    let mut out = default_section("signals");
    for key in [
        "unixSocketPubSub",
        "experimentalGithubSignals",
        "experimentalCrossAgentSignals",
        "experimentalScheduleTools",
        "experimentalKnowledge",
    ] {
        if let Some(Value::Bool(value)) = field(raw, key) {
            out.insert(key.into(), Value::Bool(*value));
        }
    }
    out.insert(
        "githubPollIntervalMs".into(),
        parse_github_poll_interval_ms(field(raw, "githubPollIntervalMs")),
    );
    out
}

pub fn parse_mcp_discovery_settings(raw: Option<&Value>) -> Obj {
    let raw = raw.filter(|v| is_object_like(Some(v)));
    let mut out = default_section("mcp");
    for key in ["claudeCodeGlobal", "codexGlobal"] {
        if let Some(Value::Bool(value)) = field(raw, key) {
            out.insert(key.into(), Value::Bool(*value));
        }
    }
    out
}

pub fn custom_provider_id(name: &str) -> String {
    let lowered = js_trim(name).to_lowercase();
    let mut out = String::new();
    let mut in_gap = false;
    for c in lowered.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            in_gap = false;
        } else if !in_gap {
            out.push('-');
            in_gap = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "provider".to_string()
    } else {
        trimmed.to_string()
    }
}
