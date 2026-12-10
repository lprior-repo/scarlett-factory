//! `DEFAULTS`, viewport presets and other constants of `onboarding/settings.ts`.

use serde_json::{Value, json};

use crate::js::Obj;

pub const MASTRA_GATEWAY_PROVIDER: &str = "mastra-gateway";
pub const MASTRA_GATEWAY_DEFAULT_URL: &str = "https://gateway-api.mastra.ai";
pub const OBSERVABILITY_AUTH_PREFIX: &str = "observability:";
pub const GITHUB_POLL_INTERVAL_DEFAULT_MS: i64 = 300_000;
pub const GITHUB_POLL_INTERVAL_MIN_MS: i64 = 10_000;
pub const GITHUB_POLL_INTERVAL_MAX_MS: i64 = 2_147_483_647;
pub const MAX_VIEWPORT_DIMENSION: i64 = 10_000;
pub const PREVIEW_LINES_MAX: i64 = 8;
pub const DEFAULT_PREVIEW_LINES: i64 = 2;
pub const WEB_SEARCH_PROVIDER_VALUES: [&str; 3] = ["auto", "tavily", "parallel"];
pub const BROWSER_PROVIDERS: [&str; 2] = ["stagehand", "agent-browser"];
pub const STAGEHAND_ENVS: [&str; 2] = ["LOCAL", "BROWSERBASE"];
pub const THINKING_LEVEL_VALUES: [&str; 6] = ["off", "low", "medium", "high", "xhigh", "max"];

/// Named viewport presets offered by `/browser set viewport`, as `(name, width, height)`.
pub const VIEWPORT_PRESETS: [(&str, i64, i64); 5] = [
    ("desktop", 1280, 720),
    ("desktop-hd", 1920, 1080),
    ("laptop", 1440, 900),
    ("tablet", 768, 1024),
    ("mobile", 390, 844),
];

/// `defaultVoiceEngine()`: on-device recognizer on macOS, cloud elsewhere.
pub fn default_voice_engine() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos-native"
    } else {
        "cloud"
    }
}

/// `STORAGE_DEFAULTS`.
pub fn storage_defaults() -> Obj {
    let mut o = Obj::new();
    o.insert("backend".into(), json!("libsql"));
    o.insert("libsql".into(), json!({}));
    o.insert("pg".into(), json!({}));
    o
}

fn viewport_desktop() -> Value {
    json!({ "width": 1280, "height": 720 })
}

/// A fresh copy of `DEFAULTS` (`structuredClone(DEFAULTS)`), key order as in the TS literal.
pub fn defaults() -> Obj {
    let mut o = Obj::new();
    o.insert(
        "onboarding".into(),
        json!({
            "completedAt": null,
            "skippedAt": null,
            "version": 0,
            "modePackId": null,
            "omPackId": null
        }),
    );
    o.insert(
        "models".into(),
        json!({
            "activeModelPackId": null,
            "modePackOverrides": {},
            "packFallbacks": {},
            "packAccountPreferences": {},
            "modeDefaults": {},
            "modeThinkingDefaults": {},
            "activeOmPackId": null,
            "omModelOverride": null,
            "observerModelOverride": null,
            "observerModelSelection": null,
            "reflectorModelOverride": null,
            "reflectorModelSelection": null,
            "omObservationThreshold": null,
            "omReflectionThreshold": null,
            "omCavemanObservations": null,
            "omObserveAttachments": null,
            "subagentModels": {},
            "goalJudgeModel": null,
            "goalMaxTurns": null
        }),
    );
    o.insert(
        "preferences".into(),
        json!({
            "yolo": null,
            "theme": "auto",
            "thinkingLevel": "off",
            "subagentsEnabled": false,
            "previewLines": DEFAULT_PREVIEW_LINES,
            "webSearchProvider": "auto",
            "mouseDialogs": false,
            "mouseInput": false
        }),
    );
    o.insert("storage".into(), Value::Object(storage_defaults()));
    o.insert("customModelPacks".into(), json!([]));
    o.insert("customProviders".into(), json!([]));
    o.insert("modelUseCounts".into(), json!({}));
    o.insert("updateDismissedVersion".into(), Value::Null);
    o.insert("memoryGateway".into(), json!({}));
    o.insert("lsp".into(), json!(false));
    o.insert(
        "browser".into(),
        json!({
            "enabled": false,
            "provider": "stagehand",
            "headless": false,
            "viewport": viewport_desktop(),
            "stagehand": { "env": "LOCAL" }
        }),
    );
    o.insert("shellPassthrough".into(), json!({ "mode": "default" }));
    o.insert(
        "voice".into(),
        json!({
            "enabled": false,
            "engine": default_voice_engine(),
            "provider": crate::stt::DEFAULT_STT_PROVIDER
        }),
    );
    o.insert("experimentalAgent".into(), Value::Null);
    o.insert("backgroundTools".into(), json!({ "enabled": false }));
    o.insert(
        "signals".into(),
        json!({
            "unixSocketPubSub": false,
            "experimentalGithubSignals": false,
            "experimentalCrossAgentSignals": false,
            "experimentalScheduleTools": false,
            "experimentalKnowledge": false,
            "githubPollIntervalMs": GITHUB_POLL_INTERVAL_DEFAULT_MS
        }),
    );
    o.insert(
        "mcp".into(),
        json!({ "claudeCodeGlobal": false, "codexGlobal": false }),
    );
    o.insert(
        "observability".into(),
        json!({ "resources": {}, "localTracing": false }),
    );
    o.insert("factory".into(), Value::Null);
    o
}

/// `DEFAULTS[section]` as an object (empty when absent or not an object).
pub fn default_section(section: &str) -> Obj {
    match defaults().remove(section) {
        Some(Value::Object(map)) => map,
        _ => Obj::new(),
    }
}

/// `DEFAULTS[section][key]`, `null` when absent.
pub fn default_value(section: &str, key: &str) -> Value {
    default_section(section).remove(key).unwrap_or(Value::Null)
}
