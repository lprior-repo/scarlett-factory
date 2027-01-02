use serde_json::{Value, json};

use crate::settings::js::Obj;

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

pub const VIEWPORT_PRESETS: [(&str, i64, i64); 5] = [
    ("desktop", 1280, 720),
    ("desktop-hd", 1920, 1080),
    ("laptop", 1440, 900),
    ("tablet", 768, 1024),
    ("mobile", 390, 844),
];

pub fn default_voice_engine() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos-native"
    } else {
        "cloud"
    }
}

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

fn onboarding_defaults() -> Value {
    json!({
        "completedAt": null,
        "skippedAt": null,
        "version": 0,
        "modePackId": null,
        "omPackId": null
    })
}

fn model_defaults() -> Value {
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
    })
}

fn preference_defaults() -> Value {
    json!({
        "yolo": null,
        "theme": "auto",
        "thinkingLevel": "off",
        "subagentsEnabled": false,
        "previewLines": DEFAULT_PREVIEW_LINES,
        "webSearchProvider": "auto",
        "mouseDialogs": false,
        "mouseInput": false
    })
}

fn browser_defaults() -> Value {
    json!({
        "enabled": false,
        "provider": "stagehand",
        "headless": false,
        "viewport": viewport_desktop(),
        "stagehand": { "env": "LOCAL" }
    })
}

fn voice_defaults() -> Value {
    json!({
        "enabled": false,
        "engine": default_voice_engine(),
        "provider": crate::settings::stt::DEFAULT_STT_PROVIDER
    })
}

fn signal_defaults() -> Value {
    json!({
        "unixSocketPubSub": false,
        "experimentalGithubSignals": false,
        "experimentalCrossAgentSignals": false,
        "experimentalScheduleTools": false,
        "experimentalKnowledge": false,
        "githubPollIntervalMs": GITHUB_POLL_INTERVAL_DEFAULT_MS
    })
}

pub fn defaults() -> Obj {
    let mut o = Obj::new();
    o.insert("onboarding".into(), onboarding_defaults());
    o.insert("models".into(), model_defaults());
    o.insert("preferences".into(), preference_defaults());
    o.insert("storage".into(), Value::Object(storage_defaults()));
    o.insert("customModelPacks".into(), json!([]));
    o.insert("customProviders".into(), json!([]));
    o.insert("modelUseCounts".into(), json!({}));
    o.insert("updateDismissedVersion".into(), Value::Null);
    o.insert("lsp".into(), json!(false));
    o.insert("browser".into(), browser_defaults());
    o.insert("shellPassthrough".into(), json!({ "mode": "default" }));
    o.insert("voice".into(), voice_defaults());
    o.insert("experimentalAgent".into(), Value::Null);
    o.insert("backgroundTools".into(), json!({ "enabled": false }));
    o.insert("signals".into(), signal_defaults());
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

pub fn default_section(section: &str) -> Obj {
    match defaults().remove(section) {
        Some(Value::Object(map)) => map,
        _ => Obj::new(),
    }
}

pub fn default_value(section: &str, key: &str) -> Value {
    match default_section(section).remove(key) {
        Some(value) => value,
        None => Value::Null,
    }
}
