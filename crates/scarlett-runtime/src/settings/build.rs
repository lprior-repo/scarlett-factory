use serde_json::Value;

use crate::settings::defaults::{default_section, storage_defaults};
use crate::settings::js::{self, Obj};
use crate::settings::model::SettingsError;
use crate::settings::parse;
use crate::settings::providers;
use crate::settings::sections;

const FACTORY_KEYS: [&str; 12] = [
    "url",
    "orgId",
    "projectId",
    "projectName",
    "environmentId",
    "environmentName",
    "factoryProjectId",
    "factoryProjectName",
    "projectRepositoryId",
    "repositorySlug",
    "sessionId",
    "branch",
];

fn object_or_empty(v: Option<&Value>) -> Value {
    match v {
        Some(v) if js::is_object_like(Some(v)) => v.clone(),
        _ => Value::Object(Obj::new()),
    }
}

fn parse_factory(raw: Option<&Value>) -> Value {
    let Some(Value::Object(obj)) = raw else {
        return Value::Null;
    };
    if !FACTORY_KEYS
        .iter()
        .all(|k| matches!(obj.get(*k), Some(Value::String(s)) if !s.is_empty()))
    {
        return Value::Null;
    }
    let mut parsed = Obj::new();
    for k in FACTORY_KEYS {
        if let Some(v) = obj.get(k) {
            parsed.insert(k.to_string(), v.clone());
        }
    }
    if matches!(obj.get("active"), Some(Value::Bool(false))) {
        parsed.insert("active".to_string(), Value::Bool(false));
    }
    Value::Object(parsed)
}

fn experimental_agent(raw: Option<&Value>, settings_path: &str) -> (Value, Option<String>) {
    match raw {
        None | Some(Value::Null) => (Value::Null, None),
        Some(v @ Value::String(s)) if s == "durable" || s == "evented" => (v.clone(), None),
        Some(v) => (v.clone(), Some(settings_path.to_string())),
    }
}

fn build_models(raw: Option<&Value>, custom_packs: &[Value]) -> Obj {
    let mode_pack_overrides = parse::parse_mode_pack_overrides(js::field(raw, "modePackOverrides"));
    let mut models = default_section("models");
    js::spread_into(&mut models, raw);
    models.insert(
        "modePackOverrides".into(),
        Value::Object(mode_pack_overrides.clone()),
    );
    models.insert(
        "modeThinkingDefaults".into(),
        Value::Object(parse::parse_mode_thinking_defaults(js::field(
            raw,
            "modeThinkingDefaults",
        ))),
    );
    models.insert(
        "packFallbacks".into(),
        Value::Object(parse::load_pack_fallbacks(
            js::field(raw, "packFallbacks"),
            custom_packs,
        )),
    );
    models.insert(
        "packAccountPreferences".into(),
        Value::Object(parse::load_pack_account_preferences(
            js::field(raw, "packAccountPreferences"),
            custom_packs,
            &mode_pack_overrides,
        )),
    );
    models
}

fn build_storage(raw: Option<&Value>) -> Obj {
    let defaults = storage_defaults();
    let mut storage = defaults.clone();
    js::spread_into(&mut storage, raw);
    let mut libsql = js::spread(defaults.get("libsql"));
    js::spread_into(&mut libsql, js::field(raw, "libsql"));
    let mut pg = js::spread(defaults.get("pg"));
    js::spread_into(&mut pg, js::field(raw, "pg"));
    storage.insert("libsql".into(), Value::Object(libsql));
    storage.insert("pg".into(), Value::Object(pg));
    storage
}

fn insert_feature_sections(doc: &mut Obj, raw: Option<&Value>, ea_value: Value) {
    doc.insert(
        "customProviders".into(),
        Value::Array(providers::parse_custom_providers(js::field(
            raw,
            "customProviders",
        ))),
    );
    doc.insert(
        "modelUseCounts".into(),
        object_or_empty(js::field(raw, "modelUseCounts")),
    );
    doc.insert(
        "updateDismissedVersion".into(),
        match js::field(raw, "updateDismissedVersion") {
            Some(Value::String(s)) => Value::String(s.clone()),
            _ => Value::Null,
        },
    );
    match sections::parse_lsp_setting(js::field(raw, "lsp")) {
        Some(v) => doc.insert("lsp".into(), v),
        None => doc.shift_remove("lsp"),
    };
    doc.insert(
        "browser".into(),
        Value::Object(sections::parse_browser_settings(js::field(raw, "browser"))),
    );
    doc.insert(
        "shellPassthrough".into(),
        Value::Object(sections::parse_shell_passthrough_settings(js::field(
            raw,
            "shellPassthrough",
        ))),
    );
    doc.insert(
        "voice".into(),
        Value::Object(sections::parse_voice_settings(js::field(raw, "voice"))),
    );
    doc.insert("experimentalAgent".into(), ea_value);
    doc.shift_remove("_experimentalAgentSettingsPath");
    doc.insert(
        "backgroundTools".into(),
        Value::Object(parse::parse_background_tool_settings(js::field(
            raw,
            "backgroundTools",
        ))),
    );
    doc.insert(
        "signals".into(),
        Value::Object(parse::parse_signal_settings(js::field(raw, "signals"))),
    );
    doc.insert(
        "mcp".into(),
        Value::Object(parse::parse_mcp_discovery_settings(js::field(raw, "mcp"))),
    );
    doc.insert(
        "observability".into(),
        Value::Object(sections::parse_observability_settings(js::field(
            raw,
            "observability",
        ))),
    );
    doc.insert("factory".into(), parse_factory(js::field(raw, "factory")));
}

pub(crate) fn build_doc(
    raw: &Value,
    settings_path: &str,
    keep_unknown: bool,
) -> Result<(Obj, Option<String>), SettingsError> {
    if matches!(raw, Value::Null) {
        return Err(SettingsError::TypeError("cannot read properties of null"));
    }
    let r = Some(raw);
    let mut doc = if keep_unknown {
        js::spread(r)
    } else {
        Obj::new()
    };

    let custom_packs: Vec<Value> = match js::field(r, "customModelPacks") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    let (ea_value, ea_path) = experimental_agent(js::field(r, "experimentalAgent"), settings_path);

    let mut onboarding = default_section("onboarding");
    js::spread_into(&mut onboarding, js::field(r, "onboarding"));

    doc.insert("onboarding".into(), Value::Object(onboarding));
    doc.insert(
        "models".into(),
        Value::Object(build_models(js::field(r, "models"), &custom_packs)),
    );
    doc.insert(
        "preferences".into(),
        Value::Object(parse::parse_preferences(js::field(r, "preferences"))),
    );
    doc.insert(
        "storage".into(),
        Value::Object(build_storage(js::field(r, "storage"))),
    );
    doc.insert("customModelPacks".into(), Value::Array(custom_packs));
    insert_feature_sections(&mut doc, r, ea_value);
    Ok((doc, ea_path))
}
