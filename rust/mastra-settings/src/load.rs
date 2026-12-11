//! `loadSettings` (settings.js:676-752).

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::build::build_doc;
use crate::js::{self, Obj};
use crate::migrate::{migrate_from_auth, migrate_legacy_varied_pack};
use crate::model::{Settings, SettingsError};
use crate::save::{save_settings, write_file_atomically};

/// `loadSettings`. `migrateFromAuth` runs first and its errors propagate. Any failure after
/// that point (read, parse, save) falls back to `DEFAULTS`, as the JS `catch` does.
pub fn load_settings(app_data_dir: &Path, settings_path: &Path) -> Result<Settings, SettingsError> {
    migrate_from_auth(app_data_dir, settings_path)?;
    let mut settings = if settings_path.exists() {
        load_existing(settings_path).unwrap_or_else(|_| Settings::defaults())
    } else {
        Settings::defaults()
    };
    settings.remember_loaded();
    Ok(settings)
}

<<<<<<< HEAD
=======
/// Boot-time read in `sdk/src/index.ts` (`applyModeDefaultsToModes`, called at startup): `modeDefaults[mode.id]`
/// on a null or undefined `modeDefaults` throws a TypeError as soon as a mode is mapped. Any other value indexes without throwing.
pub fn check_boot_mode_defaults(settings: &Settings) -> Result<(), SettingsError> {
    match settings
        .doc
        .get("models")
        .and_then(Value::as_object)
        .and_then(|models| models.get("modeDefaults"))
    {
        Some(Value::Null) | None => Err(SettingsError::TypeError(
            "Cannot read properties of null (reading 'modeDefaults')",
        )),
        Some(_) => Ok(()),
    }
}

>>>>>>> origin/main
/// Object or array: the shapes JS `typeof x === "object"` accepts and spreads from.
fn object_or_array(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| matches!(x, Value::Object(_) | Value::Array(_)))
}

fn load_existing(path: &Path) -> Result<Settings, SettingsError> {
    let raw: Value = serde_json::from_str(&fs::read_to_string(path)?)?;
    let path_text = path.to_string_lossy();
    let (doc, experimental_agent_settings_path) = build_doc(&raw, &path_text, true)?;
    let mut settings = Settings {
        doc,
        experimental_agent_settings_path,
        loaded_signals: None,
    };

    let mut changed = migrate_om_model_id(&raw, &mut settings.doc);
    if migrate_legacy_varied_pack(&mut settings.doc)? {
        changed = true;
    }
    if changed {
        save_settings(&mut settings, path)?;
    } else if js::finite_number(js::field(
        object_or_array(js::field(Some(&raw), "preferences")),
        "previewLines",
    ))
    .is_none()
    {
        persist_preview_lines(&raw, &settings, path);
    }
    Ok(settings)
}

/// `raw.models.omModelId` becomes `models.omModelOverride` when the override is unset.
fn migrate_om_model_id(raw: &Value, doc: &mut Obj) -> bool {
    let Some(om_model_id) = js::field(js::field(Some(raw), "models"), "omModelId") else {
        return false;
    };
    if !js::truthy(Some(om_model_id)) {
        return false;
    }
    let Some(Value::Object(models)) = doc.get_mut("models") else {
        return false;
    };
    if js::truthy(models.get("omModelOverride")) {
        return false;
    }
    models.insert("omModelOverride".to_string(), om_model_id.clone());
    true
}

/// Rewrites the file with `preferences.previewLines` filled in. Write errors are ignored, as the
/// JS version wraps this write in its own `try`/`catch`.
fn persist_preview_lines(raw: &Value, settings: &Settings, path: &Path) {
    let raw_preferences = object_or_array(js::field(Some(raw), "preferences"));
    let mut preferences = js::spread(raw_preferences);
    let preview_lines = settings
        .doc
        .get("preferences")
        .and_then(|p| p.get("previewLines"))
        .cloned()
        .unwrap_or(Value::Null);
    preferences.insert("previewLines".to_string(), preview_lines);

    let mut out = js::spread(Some(raw));
    out.insert("preferences".to_string(), Value::Object(preferences));
    if let Ok(text) = serde_json::to_string_pretty(&out) {
        let _ = write_file_atomically(path, &text);
    }
}
