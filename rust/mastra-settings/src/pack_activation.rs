//! Shared model-pack resolution and activation (`onboarding/pack-activation.js`).
//!
//! Stable public API (also used by `SessionRowsMulti` for `hydrateFactorySession` model resolution):
//! - [`list_resolvable_mode_packs`] / [`list_valid_mode_pack_ids`]: builtin packs plus saved custom
//!   packs (`custom:<name>`).
//! - [`resolve_mode_pack_arg`]: a `--pack` argument to a canonical pack id.
//! - [`resolve_pack_selection`]: the model, subagent models and fallback route for a pack and mode.
//! - [`activate_mode_pack_in_settings`]: the settings mutation /models → Activate performs.
//! - [`resolve_mode_pack_models`]: a pack's models with `modePackOverrides` applied.
//!
//! Model ids are read as non-empty strings; a truthy non-string model id has no native equivalent
//! and is treated as unset.

use serde_json::{Map, Value};

use crate::js::{Obj, js_trim, spread_into, string_value};
use crate::model::{Settings, SettingsError};
use crate::packs::{
    ModePack, list_builtin_mode_packs, resolve_mode_pack_fallback_chain, saved_custom_pack,
};

/// Outcome of [`resolve_mode_pack_arg`]; `Unknown` carries the message the JS CLI prints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModePackArg {
    Resolved(String),
    Unknown(String),
}

/// A fallback route entry (`modelRoute.entries[]`).
#[derive(Debug, Clone, PartialEq)]
pub struct RouteEntry {
    pub id: String,
    pub label: Option<Value>,
    pub model_id: String,
    pub account_id: Option<String>,
    pub memory_model_id: Option<String>,
}

/// What activating a pack in a mode applies to a session (`resolvePackSelection`).
#[derive(Debug, Clone, PartialEq)]
pub struct PackSelection {
    pub model_id: String,
    /// `explore`, `plan`, `execute` in that order; only the modes the pack sets are present.
    pub subagent_models: Vec<(&'static str, String)>,
    pub model_route: Vec<RouteEntry>,
}

impl PackSelection {
    /// The JS `resolvePackSelection` result as JSON (absent optional fields are omitted).
    pub fn to_json(&self) -> Value {
        let mut out = Obj::new();
        out.insert("modelId".to_owned(), Value::String(self.model_id.clone()));
        let subagents: Obj = self
            .subagent_models
            .iter()
            .map(|(agent, model)| ((*agent).to_owned(), Value::String(model.clone())))
            .collect();
        out.insert("subagentModels".to_owned(), Value::Object(subagents));
        let entries = self.model_route.iter().map(RouteEntry::to_json).collect();
        let mut route = Obj::new();
        route.insert("entries".to_owned(), Value::Array(entries));
        out.insert("modelRoute".to_owned(), Value::Object(route));
        Value::Object(out)
    }
}

impl RouteEntry {
    fn to_json(&self) -> Value {
        let mut out = Obj::new();
        out.insert("id".to_owned(), Value::String(self.id.clone()));
        if let Some(label) = &self.label {
            out.insert("label".to_owned(), label.clone());
        }
        out.insert("modelId".to_owned(), Value::String(self.model_id.clone()));
        if let Some(account) = &self.account_id {
            out.insert("accountId".to_owned(), Value::String(account.clone()));
        }
        if let Some(memory) = &self.memory_model_id {
            out.insert("memoryModelId".to_owned(), Value::String(memory.clone()));
        }
        Value::Object(out)
    }
}

fn models_of(settings: &Settings) -> Option<&Obj> {
    settings.doc.get("models").and_then(Value::as_object)
}

fn saved_custom_packs(settings: &Settings) -> &[Value] {
    settings
        .doc
        .get("customModelPacks")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// `models[mode]` when it is a non-empty string.
fn mode_model(models: &Obj, mode: &str) -> Option<String> {
    string_value(models.get(mode))
        .filter(|model| !model.is_empty())
        .map(str::to_owned)
}

/// Every pack id that can be activated: builtins plus saved custom packs.
pub fn list_resolvable_mode_packs(settings: &Settings) -> Result<Vec<ModePack>, SettingsError> {
    let mut packs = list_builtin_mode_packs();
    for saved in saved_custom_packs(settings) {
        packs.push(saved_custom_pack(saved)?);
    }
    Ok(packs)
}

/// The valid `--pack` values, in display order.
pub fn list_valid_mode_pack_ids(settings: &Settings) -> Result<Vec<String>, SettingsError> {
    Ok(list_resolvable_mode_packs(settings)?
        .into_iter()
        .map(|pack| pack.id)
        .collect())
}

/// Resolve a `--pack` argument. Accepts a builtin id, `custom:<name>`, or a bare custom name; a
/// builtin id wins a collision with a custom name.
pub fn resolve_mode_pack_arg(settings: &Settings, raw: &str) -> Result<ModePackArg, SettingsError> {
    let input = js_trim(raw);
    let valid = list_valid_mode_pack_ids(settings)?;
    if !input.is_empty() && valid.iter().any(|id| id == input) {
        return Ok(ModePackArg::Resolved(input.to_owned()));
    }
    if !input.is_empty() && !input.starts_with("custom:") {
        let as_custom = format!("custom:{input}");
        if valid.contains(&as_custom) {
            return Ok(ModePackArg::Resolved(as_custom));
        }
    }
    Ok(ModePackArg::Unknown(format!(
        "Unknown model pack: \"{raw}\". Valid packs: {} (a custom pack also accepts its bare name, e.g. \"Kimi\" for \"custom:Kimi\")",
        valid.join(", ")
    )))
}

/// A pack's models with `modePackOverrides[id]` applied. Custom packs carry their models as saved.
pub fn resolve_mode_pack_models(settings: &Settings, pack: &ModePack) -> Obj {
    let mut out = pack.models.clone();
    if pack.id.starts_with("custom:") || pack.id == "custom" {
        return out;
    }
    let overrides = models_of(settings)
        .and_then(|models| models.get("modePackOverrides"))
        .and_then(|all| all.get(pack.id.as_str()));
    spread_into(&mut out, overrides);
    out
}

/// Resolve what activating `pack_id` in `mode_id` applies. `None` when the pack is unknown or
/// the pack has no model for that mode.
pub fn resolve_pack_selection(
    settings: &Settings,
    pack_id: &str,
    mode_id: &str,
) -> Result<Option<PackSelection>, SettingsError> {
    let packs = list_resolvable_mode_packs(settings)?;
    // JS builds a `Map` by id, so a later duplicate overwrites an earlier one.
    let Some(pack) = packs.iter().rev().find(|pack| pack.id == pack_id) else {
        return Ok(None);
    };
    let pack_models = resolve_mode_pack_models(settings, pack);
    let Some(model_id) = mode_model(&pack_models, mode_id) else {
        return Ok(None);
    };
    let subagent_models = [("explore", "fast"), ("plan", "plan"), ("execute", "build")]
        .into_iter()
        .filter_map(|(agent, mode)| mode_model(&pack_models, mode).map(|model| (agent, model)))
        .collect();

    let empty = Obj::new();
    let fallbacks = models_of(settings)
        .and_then(|models| models.get("packFallbacks"))
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut model_route = Vec::new();
    for route_id in
        resolve_mode_pack_fallback_chain(fallbacks, pack_id, saved_custom_packs(settings))
    {
        let Some(route_pack) = packs.iter().rev().find(|pack| pack.id == route_id) else {
            continue;
        };
        let route_models = resolve_mode_pack_models(settings, route_pack);
        let Some(route_model) = mode_model(&route_models, mode_id) else {
            continue;
        };
        let account_id = models_of(settings)
            .and_then(|models| models.get("packAccountPreferences"))
            .and_then(|prefs| prefs.get(route_id.as_str()))
            .and_then(|by_model| by_model.get(route_model.as_str()));
        model_route.push(RouteEntry {
            label: route_pack.name.clone(),
            account_id: string_value(account_id)
                .filter(|account| !account.is_empty())
                .map(str::to_owned),
            memory_model_id: string_value(route_models.get("memory"))
                .filter(|memory| !memory.is_empty())
                .map(str::to_owned),
            id: route_id,
            model_id: route_model,
        });
    }

    Ok(Some(PackSelection {
        model_id,
        subagent_models,
        model_route,
    }))
}

/// Mutate settings the way /models → Activate does: the global default pack becomes `pack_id`,
/// custom packs supply `modeDefaults`, and the per-agent subagent overrides are cleared. The
/// caller persists with `save_settings`.
pub fn activate_mode_pack_in_settings(
    settings: &mut Settings,
    pack_id: &str,
) -> Result<(), SettingsError> {
    models_mut(settings)?.insert(
        "activeModelPackId".to_owned(),
        Value::String(pack_id.to_owned()),
    );
    // JS lists packs only on the custom branch, so a malformed saved pack cannot break a builtin.
    let mode_defaults = if pack_id.starts_with("custom:") {
        // JS `Array.prototype.find`: the first match wins here, unlike the map lookups above.
        list_resolvable_mode_packs(settings)?
            .into_iter()
            .find(|pack| pack.id == pack_id)
            .map(|pack| pack.models)
    } else {
        Some(Obj::new())
    };
    let models = models_mut(settings)?;
    if let Some(defaults) = mode_defaults {
        models.insert("modeDefaults".to_owned(), Value::Object(defaults));
    }
    models.insert("subagentModels".to_owned(), Value::Object(Map::new()));
    Ok(())
}

fn models_mut(settings: &mut Settings) -> Result<&mut Obj, SettingsError> {
    settings
        .doc
        .get_mut("models")
        .and_then(Value::as_object_mut)
        .ok_or(SettingsError::TypeError(
            "cannot set properties of undefined",
        ))
}
