use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::settings::defaults::{
    BROWSER_PROVIDERS, MAX_VIEWPORT_DIMENSION, STAGEHAND_ENVS, VIEWPORT_PRESETS, default_section,
    default_value, default_voice_engine,
};
use crate::settings::js::{
    Obj, entries, field, is_object_like, js_integer, js_trim, string_value, trimmed_nonempty,
};
use crate::settings::stt::{DEFAULT_STT_PROVIDER, resolve_stt_model};

fn is_valid_dimension(value: Option<&Value>) -> bool {
    js_integer(value).is_some_and(|d| (1..=MAX_VIEWPORT_DIMENSION).contains(&d))
}

pub fn parse_stored_viewport(raw: Option<&Value>) -> Value {
    match raw {
        Some(Value::String(s)) if s == "window" => json!("window"),
        Some(v @ Value::Object(_))
            if is_valid_dimension(field(Some(v), "width"))
                && is_valid_dimension(field(Some(v), "height")) =>
        {
            json!({ "width": field(Some(v), "width"), "height": field(Some(v), "height") })
        }
        _ => match VIEWPORT_PRESETS.first() {
            Some((_, width, height)) => json!({ "width": width, "height": height }),
            None => json!({ "width": 1280, "height": 720 }),
        },
    }
}

fn parse_stagehand_model(value: Option<&Value>) -> Option<String> {
    let model = js_trim(string_value(value)?);
    let separator = model.find('/')?;
    let suffix = separator
        .checked_add(1)
        .and_then(|start| model.get(start..));
    if separator == 0 || suffix.is_none_or(|suffix| js_trim(suffix).is_empty()) {
        return None;
    }
    Some(model.to_string())
}

pub fn parse_browser_settings(raw: Option<&Value>) -> Obj {
    let raw = raw.filter(|v| is_object_like(Some(v)));
    let raw_stagehand = field(raw, "stagehand").filter(|v| is_object_like(Some(v)));
    let raw_agent_browser = field(raw, "agentBrowser").filter(|v| is_object_like(Some(v)));

    let mut out = default_section("browser");
    if let Some(Value::Bool(enabled)) = field(raw, "enabled") {
        out.insert("enabled".into(), json!(enabled));
    }
    if let Some(provider) =
        string_value(field(raw, "provider")).filter(|p| BROWSER_PROVIDERS.contains(p))
    {
        out.insert("provider".into(), json!(provider));
    }
    if let Some(Value::Bool(headless)) = field(raw, "headless") {
        out.insert("headless".into(), json!(headless));
    }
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
    let stagehand_default_env = match field(out.get("stagehand"), "env") {
        Some(env) => env.clone(),
        None => Value::Null,
    };
    let env = match env {
        Some(env) => json!(env),
        None => stagehand_default_env,
    };
    stagehand.insert("env".into(), env);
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

pub fn parse_shell_passthrough_settings(raw: Option<&Value>) -> Obj {
    let raw = raw.filter(|v| is_object_like(Some(v)));
    let executable = trimmed_nonempty(field(raw, "executable"));
    let family = trimmed_nonempty(field(raw, "family"));
    let mode = trimmed_nonempty(field(raw, "mode")).or_else(|| {
        executable.is_none().then(
            || match default_value("shellPassthrough", "mode").as_str() {
                Some(mode) => mode.to_string(),
                None => String::new(),
            },
        )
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

pub fn parse_voice_settings(raw: Option<&Value>) -> Obj {
    let raw = raw.filter(|v| is_object_like(Some(v)));
    let enabled = match field(raw, "enabled") {
        Some(Value::Bool(b)) => *b,
        _ => match default_value("voice", "enabled").as_bool() {
            Some(enabled) => enabled,
            None => false,
        },
    };
    let engine = match string_value(field(raw, "engine")) {
        Some(e @ ("macos-native" | "cloud")) => e,
        _ => default_voice_engine(),
    };
    let provider = match string_value(field(raw, "provider")) {
        Some(provider) => provider,
        None => DEFAULT_STT_PROVIDER,
    };
    let resolved = resolve_stt_model(provider, string_value(field(raw, "model")));

    let mut out = Obj::new();
    out.insert("enabled".into(), json!(enabled));
    out.insert("engine".into(), json!(engine));
    out.insert("provider".into(), json!(resolved.provider));
    out.insert("model".into(), json!(resolved.model));
    out
}

pub fn parse_lsp_setting(raw: Option<&Value>) -> Option<Value> {
    match raw {
        Some(v @ (Value::Bool(_) | Value::Object(_) | Value::Array(_))) => Some(v.clone()),
        _ => None,
    }
}

pub(crate) fn now_iso8601() -> String {
    let duration = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration,
        Err(_) => std::time::Duration::ZERO,
    };
    let millis = duration.as_millis() as i64;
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

fn is_valid_project_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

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
