//! Shape-parsing of `settings.json` sections (`onboarding/settings.ts` `parse*`).
//! Each function mirrors one JS parser: invalid values fall back to the default.

use serde_json::{Value, json};

use crate::defaults::{
    DEFAULT_PREVIEW_LINES, GITHUB_POLL_INTERVAL_DEFAULT_MS, GITHUB_POLL_INTERVAL_MAX_MS,
    GITHUB_POLL_INTERVAL_MIN_MS, PREVIEW_LINES_MAX, THINKING_LEVEL_VALUES,
    WEB_SEARCH_PROVIDER_VALUES, default_section, default_value,
};
use crate::js::{Obj, entries, field, finite_number, is_object_like, js_trim, string_value};
use crate::packs::{prune_unknown_mode_pack_fallbacks, prune_unknown_pack_account_preferences};

fn is_thinking_level(value: Option<&Value>) -> bool {
    matches!(string_value(value), Some(v) if THINKING_LEVEL_VALUES.contains(&v))
}

/// `typeof value === "boolean" ? value : fallback`.
fn bool_or(value: Option<&Value>, default: Value) -> Value {
    match value {
        Some(Value::Bool(b)) => Value::Bool(*b),
        _ => default,
    }
}

pub fn parse_web_search_provider(value: Option<&Value>) -> Value {
    match string_value(value) {
        Some(v) if WEB_SEARCH_PROVIDER_VALUES.contains(&v) => Value::String(v.to_string()),
        _ => default_value("preferences", "webSearchProvider"),
    }
}

pub fn parse_thinking_level(value: Option<&Value>) -> Value {
    if is_thinking_level(value) {
        value.cloned().unwrap_or(Value::Null)
    } else {
        default_value("preferences", "thinkingLevel")
    }
}

/// `{ [mode]: level }` keeping only valid thinking levels.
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

/// `{ [packId]: { [mode]: model } }` keeping non-empty string overrides.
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

/// Non-empty string entries of a pack-fallback map.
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

/// Shape-parse, then drop entries whose source or target pack no longer exists.
pub fn load_pack_fallbacks(value: Option<&Value>, custom_model_packs: &[Value]) -> Obj {
    prune_unknown_mode_pack_fallbacks(&parse_pack_fallbacks(value), custom_model_packs)
}

/// Non-empty string account bindings per pack, with empty keys dropped.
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

/// `previewLines`, else the legacy `quietModeMaxToolPreviewLines`, floored and clamped to 0..=8.
pub fn parse_preview_lines(raw: Option<&Value>) -> Value {
    let value = finite_number(field(raw, "previewLines"))
        .or_else(|| finite_number(field(raw, "quietModeMaxToolPreviewLines")))
        .unwrap_or(DEFAULT_PREVIEW_LINES as f64);
    let clamped = value.floor().clamp(0.0, PREVIEW_LINES_MAX as f64);
    json!(clamped as i64)
}

/// `{ ...DEFAULTS.preferences, ...raw }` with each typed field validated.
pub fn parse_preferences(raw_preferences: Option<&Value>) -> Obj {
    let raw = raw_preferences.filter(|v| is_object_like(Some(v)));
    let mut out = default_section("preferences");
    crate::js::spread_into(&mut out, raw);
    let raw_bool = |key: &str| field(raw, key);
    out.insert(
        "thinkingLevel".into(),
        parse_thinking_level(raw_bool("thinkingLevel")),
    );
    out.insert(
        "subagentsEnabled".into(),
        bool_or(
            raw_bool("subagentsEnabled"),
            default_value("preferences", "subagentsEnabled"),
        ),
    );
    out.insert("previewLines".into(), parse_preview_lines(raw));
    out.insert(
        "webSearchProvider".into(),
        parse_web_search_provider(raw_bool("webSearchProvider")),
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

/// `githubPollIntervalMs`: floored, below 10 s falls back to the default, capped at the max.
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

/// `{ enabled }` of background tool settings.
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

/// The signal toggles, each a boolean with its default, plus the poll interval.
pub fn parse_signal_settings(raw_signals: Option<&Value>) -> Obj {
    let raw = raw_signals.filter(|v| is_object_like(Some(v)));
    let mut out = Obj::new();
    for key in [
        "unixSocketPubSub",
        "experimentalGithubSignals",
        "experimentalCrossAgentSignals",
        "experimentalScheduleTools",
        "experimentalKnowledge",
    ] {
        out.insert(
            key.into(),
            bool_or(field(raw, key), default_value("signals", key)),
        );
    }
    out.insert(
        "githubPollIntervalMs".into(),
        parse_github_poll_interval_ms(field(raw, "githubPollIntervalMs")),
    );
    out
}

/// `{ claudeCodeGlobal, codexGlobal }` of MCP discovery settings.
pub fn parse_mcp_discovery_settings(raw: Option<&Value>) -> Obj {
    let raw = raw.filter(|v| is_object_like(Some(v)));
    let mut out = Obj::new();
    out.insert(
        "claudeCodeGlobal".into(),
        bool_or(
            field(raw, "claudeCodeGlobal"),
            default_value("mcp", "claudeCodeGlobal"),
        ),
    );
    out.insert(
        "codexGlobal".into(),
        bool_or(
            field(raw, "codexGlobal"),
            default_value("mcp", "codexGlobal"),
        ),
    );
    out
}

/// `getCustomProviderId`: trimmed, lower-cased, non-alphanumeric runs to `-`, outer `-` trimmed.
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
