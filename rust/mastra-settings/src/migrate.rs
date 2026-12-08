//! Legacy migrations run by `loadSettings`: `migrateFromAuth` (settings.js:567-650) and
//! `migrateLegacyVariedPack` (settings.js:651-675).

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::build::build_doc;
use crate::js::{self, Obj};
use crate::model::{Settings, SettingsError};
use crate::save::{save_settings, write_file_atomically};
use crate::sections::now_iso8601;

const LEGACY_VARIED_MODELS: [(&str, &str); 3] = [
    ("plan", "openai/gpt-5.4"),
    ("build", "anthropic/claude-sonnet-4-5"),
    ("fast", "anthropic/claude-haiku-4-5"),
];

fn legacy_varied_models() -> Obj {
    LEGACY_VARIED_MODELS
        .iter()
        .map(|(k, v)| ((*k).to_string(), Value::String((*v).to_string())))
        .collect()
}

fn is_string_eq(v: Option<&Value>, want: &str) -> bool {
    matches!(v, Some(Value::String(s)) if s == want)
}

/// Regex `(.+)` after a fixed prefix: non-empty and free of JS line terminators.
fn dot_match(m: &str) -> bool {
    !m.is_empty() && !m.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
}

/// `target[key] = value` when `target[key]` is falsy. JS throws on null or primitive targets.
/// Arrays are a deviation: JS writes a non-index property that `JSON.stringify` drops.
fn fill_if_falsy(target: Option<&mut Value>, key: &str, value: &str) -> Result<(), SettingsError> {
    match target {
        None | Some(Value::Null) => Err(SettingsError::TypeError("cannot read properties of null")),
        Some(Value::Object(map)) => {
            if !js::truthy(map.get(key)) {
                map.insert(key.to_string(), Value::String(value.to_string()));
            }
            Ok(())
        }
        Some(Value::Array(_)) => Ok(()),
        Some(_) => Err(SettingsError::TypeError(
            "cannot create property on primitive",
        )),
    }
}

/// `migrateLegacyVariedPack`: rewrites the legacy `varied` pack to `custom:varied`.
/// Returns whether anything changed.
pub(crate) fn migrate_legacy_varied_pack(doc: &mut Obj) -> Result<bool, SettingsError> {
    const LEGACY: &str = "varied";
    const CUSTOM: &str = "custom:varied";
    let active_is = is_string_eq(js::field(doc.get("models"), "activeModelPackId"), LEGACY);
    let onboarding_is = is_string_eq(js::field(doc.get("onboarding"), "modePackId"), LEGACY);
    if !active_is && !onboarding_is {
        return Ok(false);
    }

    let Some(Value::Array(packs)) = doc.get_mut("customModelPacks") else {
        return Err(SettingsError::TypeError("customModelPacks is not an array"));
    };
    let mut existing_idx = None;
    for (i, p) in packs.iter().enumerate() {
        if p.is_null() {
            return Err(SettingsError::TypeError(
                "cannot read properties of null (reading 'name')",
            ));
        }
        if is_string_eq(js::field(Some(p), "name"), "varied") {
            existing_idx = Some(i);
            break;
        }
    }
    match existing_idx {
        Some(i) => {
            let Some(Value::Object(existing)) = packs.get_mut(i) else {
                return Err(SettingsError::TypeError("named pack is not an object"));
            };
            let models_match = match existing.get("models") {
                None | Some(Value::Null) => {
                    return Err(SettingsError::TypeError(
                        "cannot read properties of undefined (reading 'plan')",
                    ));
                }
                Some(Value::Object(m)) => LEGACY_VARIED_MODELS
                    .iter()
                    .all(|(k, v)| m.get(*k) == Some(&Value::String((*v).to_string()))),
                Some(_) => false,
            };
            if !models_match {
                existing.insert("models".to_string(), Value::Object(legacy_varied_models()));
            }
        }
        None => {
            let mut pack = Obj::new();
            pack.insert("name".to_string(), Value::String(LEGACY.to_string()));
            pack.insert("models".to_string(), Value::Object(legacy_varied_models()));
            pack.insert("createdAt".to_string(), Value::String(now_iso8601()));
            packs.push(Value::Object(pack));
        }
    }

    if active_is {
        let Some(Value::Object(models)) = doc.get_mut("models") else {
            return Err(SettingsError::TypeError("models is not an object"));
        };
        models.insert(
            "activeModelPackId".to_string(),
            Value::String(CUSTOM.to_string()),
        );
        let mode_defaults_empty = match models.get("modeDefaults") {
            None | Some(Value::Null) => {
                return Err(SettingsError::TypeError(
                    "Cannot convert undefined or null to object",
                ));
            }
            Some(Value::Object(m)) => m.is_empty(),
            Some(Value::Array(a)) => a.is_empty(),
            Some(Value::String(s)) => s.is_empty(),
            Some(_) => true,
        };
        if mode_defaults_empty {
            models.insert(
                "modeDefaults".to_string(),
                Value::Object(legacy_varied_models()),
            );
        }
    }
    if onboarding_is {
        let Some(Value::Object(onboarding)) = doc.get_mut("onboarding") else {
            return Err(SettingsError::TypeError("onboarding is not an object"));
        };
        onboarding.insert("modePackId".to_string(), Value::String(CUSTOM.to_string()));
    }
    Ok(true)
}

/// `migrateFromAuth`: moves `_`-prefixed model keys from `auth.json` into settings, then
/// deletes them from `auth.json`. Returns whether a migration ran.
pub(crate) fn migrate_from_auth(
    app_data_dir: &Path,
    settings_path: &Path,
) -> Result<bool, SettingsError> {
    let auth_path = app_data_dir.join("auth.json");
    if !auth_path.exists() {
        return Ok(false);
    }
    let auth_text = fs::read_to_string(&auth_path)?;
    let Ok(auth_root) = serde_json::from_str::<Value>(&auth_text) else {
        return Ok(false);
    };
    let mut auth = match auth_root {
        Value::Null => return Err(SettingsError::AuthNotObject),
        Value::Object(m) => m,
        _ => return Ok(false),
    };
    let model_keys: Vec<String> = auth
        .keys()
        .filter(|k| k.starts_with('_'))
        .cloned()
        .collect();
    if model_keys.is_empty() {
        return Ok(false);
    }

    let path_text = settings_path.to_string_lossy().into_owned();
    let from_file = fs::read_to_string(settings_path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|raw| build_doc(&raw, &path_text, false).ok());
    let mut settings = match from_file {
        Some((doc, experimental_agent_settings_path)) => Settings {
            doc,
            experimental_agent_settings_path,
            loaded_signals: None,
        },
        None => Settings::defaults(),
    };

    if let Some(ranks @ (Value::Object(_) | Value::Array(_))) = auth.get("_modelRanks") {
        let mut merged = js::spread(Some(ranks));
        js::spread_into(&mut merged, settings.doc.get("modelUseCounts"));
        settings
            .doc
            .insert("modelUseCounts".to_string(), Value::Object(merged));
    }

    let Some(Value::Object(models)) = settings.doc.get_mut("models") else {
        return Err(SettingsError::TypeError("models is not an object"));
    };
    for key in &model_keys {
        let Some(mode) = key.strip_prefix("_modeModelId_").filter(|m| dot_match(m)) else {
            continue;
        };
        let Some(Value::String(val)) = auth.get(key) else {
            continue;
        };
        fill_if_falsy(models.get_mut("modeDefaults"), mode, val)?;
    }
    for key in &model_keys {
        if key == "_subagentModelId"
            && let Some(Value::String(val)) = auth.get(key)
        {
            fill_if_falsy(models.get_mut("subagentModels"), "default", val)?;
        }
        if let Some(name) = key
            .strip_prefix("_subagentModelId_")
            .filter(|m| dot_match(m))
            && let Some(Value::String(val)) = auth.get(key)
        {
            fill_if_falsy(models.get_mut("subagentModels"), name, val)?;
        }
    }

    save_settings(&mut settings, settings_path)?;
    for key in &model_keys {
        auth.shift_remove(key);
    }
    if let Ok(text) = serde_json::to_string_pretty(&Value::Object(auth)) {
        let _ = write_file_atomically(&auth_path, &text);
    }
    Ok(true)
}
