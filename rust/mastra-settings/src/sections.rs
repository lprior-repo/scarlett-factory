//! Browser, viewport, LSP, shell, voice and observability sections of `settings.json`.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::defaults::{
    BROWSER_PROVIDERS, MAX_VIEWPORT_DIMENSION, STAGEHAND_ENVS, VIEWPORT_PRESETS, default_value,
    default_voice_engine,
};
use crate::js::{
    Obj, entries, field, is_object_like, js_integer, js_trim, string_value, trimmed_nonempty,
};
use crate::stt::{DEFAULT_STT_PROVIDER, resolve_stt_model};

/// `isValidDimension`: an integer in `1..=MAX_VIEWPORT_DIMENSION`.
fn is_valid_dimension(value: Option<&Value>) -> bool {
    js_integer(value).is_some_and(|d| (1..=MAX_VIEWPORT_DIMENSION).contains(&d))
}

/// `parseStoredViewport`: `"window"`, a valid `{width,height}`, else the desktop preset.
pub fn parse_stored_viewport(raw: Option<&Value>) -> Value {
    match raw {
        Some(Value::String(s)) if s == "window" => json!("window"),
        Some(v @ Value::Object(_))
            if is_valid_dimension(field(Some(v), "width"))
                && is_valid_dimension(field(Some(v), "height")) =>
        {
            json!({ "width": field(Some(v), "width"), "height": field(Some(v), "height") })
        }
        _ => {
            let (_, width, height) = VIEWPORT_PRESETS[0];
            json!({ "width": width, "height": height })
        }
    }
}

/// `parseStagehandModel`: a provider-qualified `provider/model` id, trimmed; otherwise `None`.
fn parse_stagehand_model(value: Option<&Value>) -> Option<String> {
    let model = js_trim(string_value(value)?);
    let separator = model.find('/')?;
    if separator == 0 || js_trim(&model[separator + 1..]).is_empty() {
        return None;
    }
    Some(model.to_string())
}

/// `parseBrowserSettings`: validated browser section; absent optional fields are omitted.
pub fn parse_browser_settings(raw: Option<&Value>) -> Obj {
    let raw = raw.filter(|v| is_object_like(Some(v)));
    let raw_stagehand = field(raw, "stagehand").filter(|v| is_object_like(Some(v)));
    let raw_agent_browser = field(raw, "agentBrowser").filter(|v| is_object_like(Some(v)));

    let mut out = Obj::new();
    out.insert(
        "enabled".into(),
        match field(raw, "enabled") {
            Some(Value::Bool(b)) => json!(b),
            _ => default_value("browser", "enabled"),
        },
    );
    let provider = string_value(field(raw, "provider")).filter(|p| BROWSER_PROVIDERS.contains(p));
    out.insert(
        "provider".into(),
        provider.map_or_else(|| default_value("browser", "provider"), |p| json!(p)),
    );
    out.insert(
        "headless".into(),
        match field(raw, "headless") {
            Some(Value::Bool(b)) => json!(b),
            _ => default_value("browser", "headless"),
        },
    );
    for key in ["cdpUrl", "profile", "executablePath"] {
        if let Some(value) = trimmed_nonempty(field(raw, key)) {
            out.insert(key.into(), json!(value));
        }
    }
    out.insert(
        "viewport".into(),
        parse_stored_viewport(field(raw, "viewport")),
    );
    if let Some(scope) =
        string_value(field(raw, "scope")).filter(|s| *s == "shared" || *s == "thread")
    {
        out.insert("scope".into(), json!(scope));
    }

    let mut stagehand = Obj::new();
    let env = string_value(field(raw_stagehand, "env")).filter(|e| STAGEHAND_ENVS.contains(e));
    let stagehand_default_env = match default_value("browser", "stagehand") {
        Value::Object(map) => map.get("env").cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    };
    stagehand.insert(
        "env".into(),
        env.map_or(stagehand_default_env, |e| json!(e)),
    );
    for key in ["apiKey", "projectId"] {
        if let Some(value) = trimmed_nonempty(field(raw_stagehand, key)) {
            stagehand.insert(key.into(), json!(value));
        }
    }
    if let Some(model) = parse_stagehand_model(field(raw_stagehand, "model")) {
        stagehand.insert("model".into(), json!(model));
    }
    if let Some(Value::Bool(b)) = field(raw_stagehand, "preserveUserDataDir") {
        stagehand.insert("preserveUserDataDir".into(), json!(b));
    }
    out.insert("stagehand".into(), Value::Object(stagehand));

    if let Some(storage_state) = trimmed_nonempty(field(raw_agent_browser, "storageState")) {
        out.insert(
            "agentBrowser".into(),
            json!({ "storageState": storage_state }),
        );
    }
    out
}

/// `parseShellPassthroughSettings`: the default mode applies only without a custom executable.
pub fn parse_shell_passthrough_settings(raw: Option<&Value>) -> Obj {
    let raw = raw.filter(|v| is_object_like(Some(v)));
    let executable = trimmed_nonempty(field(raw, "executable"));
    let family = trimmed_nonempty(field(raw, "family"));
    let mode = trimmed_nonempty(field(raw, "mode")).or_else(|| {
        executable.is_none().then(|| {
            default_value("shellPassthrough", "mode")
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
    });

    let mut out = Obj::new();
    if let Some(mode) = mode {
        out.insert("mode".into(), json!(mode));
    }
    if let Some(executable) = executable {
        out.insert("executable".into(), json!(executable));
    }
    if let Some(family) = family {
        out.insert("family".into(), json!(family));
    }
    out
}

/// `parseVoiceSettings`: engine and STT provider/model, resolved against the STT catalogue.
pub fn parse_voice_settings(raw: Option<&Value>) -> Obj {
    let raw = raw.filter(|v| is_object_like(Some(v)));
    let enabled = match field(raw, "enabled") {
        Some(Value::Bool(b)) => *b,
        _ => default_value("voice", "enabled").as_bool().unwrap_or(false),
    };
    let engine = match string_value(field(raw, "engine")) {
        Some(e @ ("macos-native" | "cloud")) => e,
        _ => default_voice_engine(),
    };
    let provider = string_value(field(raw, "provider")).unwrap_or(DEFAULT_STT_PROVIDER);
    let resolved = resolve_stt_model(provider, string_value(field(raw, "model")));

    let mut out = Obj::new();
    out.insert("enabled".into(), json!(enabled));
    out.insert("engine".into(), json!(engine));
    out.insert("provider".into(), json!(resolved.provider));
    out.insert("model".into(), json!(resolved.model));
    out
}

/// `parseLspSettings`: booleans and any object/array are kept; other values are unset.
pub fn parse_lsp_setting(raw: Option<&Value>) -> Option<Value> {
    match raw {
        Some(v @ (Value::Bool(_) | Value::Object(_) | Value::Array(_))) => Some(v.clone()),
        _ => None,
    }
}

/// The `Date#toISOString` of the current time, used when `configuredAt` is missing.
pub(crate) fn now_iso8601() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let days = millis.div_euclid(86_400_000);
    let ms_of_day = millis.rem_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        ms_of_day / 3_600_000,
        ms_of_day / 60_000 % 60,
        ms_of_day / 1000 % 60,
        ms_of_day % 1000
    )
}

/// `VALID_PROJECT_ID = /^[a-zA-Z0-9_-]+$/`.
fn is_valid_project_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `parseObservabilitySettings`: `localTracing` plus resources with a valid `projectId`.
pub fn parse_observability_settings(raw: Option<&Value>) -> Obj {
    let mut out = Obj::new();
    let local_tracing = field(raw, "localTracing") == Some(&Value::Bool(true));
    let mut resources = Obj::new();
    if let Some(raw_resources @ Value::Object(_)) = field(raw, "resources") {
        for (key, val) in entries(raw_resources) {
            let Some(project_id) =
                string_value(field(Some(&val), "projectId")).filter(|id| is_valid_project_id(id))
            else {
                continue;
            };
            let configured_at = string_value(field(Some(&val), "configuredAt"))
                .map_or_else(now_iso8601, str::to_string);
            resources.insert(
                key,
                json!({ "projectId": project_id, "configuredAt": configured_at }),
            );
        }
    }
    out.insert("resources".into(), Value::Object(resources));
    out.insert("localTracing".into(), json!(local_tracing));
    out
}
