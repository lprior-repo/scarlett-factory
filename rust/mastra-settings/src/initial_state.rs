//! Port of the `initialState` object built in `createMastraCodeAgentController`
//! (`@mastra/code-sdk/dist/index.js`). The object is pure given the project facts, the loaded
//! plugin states, the global seed and the caller's `config.initialState`.
//!
//! JS object spread order is preserved: project and plugin keys, then the global seed, then the
//! caller's `config.initialState`, then `configDir` (which always wins).

use serde_json::{Map, Value};

use crate::js::{string_value, truthy};
use crate::om_packs::OmPackChoice;

/// Object type used for JSON state maps.
pub type Obj = Map<String, Value>;

/// Project facts read by the host. A missing field is `undefined` in JS and is omitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectInfo {
    pub root_path: String,
    pub name: Option<String>,
    pub git_branch: Option<String>,
}

/// The slice of a loaded plugin that `initialState` reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginState {
    /// `plugin.status === "active"`.
    pub active: bool,
    /// `plugin.skillPaths ?? []`.
    pub skill_paths: Vec<String>,
    /// `plugin.commandPaths ?? []`.
    pub command_paths: Vec<String>,
    /// `plugin.instructions` when truthy (a non-empty string).
    pub instructions: Option<String>,
}

/// JS `globalSettings.models.subagentModels` seed: the `default`/`_default` key becomes
/// `subagentModelId`, every other key becomes `subagentModelId_<key>`. Later keys win, as with
/// JS assignment in `Object.entries` order.
pub fn subagent_model_seed(subagent_models: &Obj) -> Obj {
    let mut seed = Obj::new();
    for (key, model_id) in subagent_models {
        let name = if key == "default" || key == "_default" {
            "subagentModelId".to_owned()
        } else {
            format!("subagentModelId_{key}")
        };
        seed.insert(name, model_id.clone());
    }
    seed
}

/// Which observational-memory role a seed entry belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OmRole {
    Observer,
    Reflector,
}

/// JS `resolveOmRoleModel(settings, role, builtinOmPacks)` (`@mastra/code-sdk` dist
/// `onboarding/settings.js` L866-878). Returns the value the JS returns when it is truthy, else
/// `None`. A `"auto"` selection, a `null` override with no pack, and an empty pack model all map to
/// `None`.
pub fn resolve_om_role_model(models: &Obj, role: OmRole, packs: &[OmPackChoice]) -> Option<Value> {
    let (selection_key, override_key) = match role {
        OmRole::Observer => ("observerModelSelection", "observerModelOverride"),
        OmRole::Reflector => ("reflectorModelSelection", "reflectorModelOverride"),
    };
    let selection = models.get(selection_key);
    if string_value(selection) == Some("auto") {
        return None;
    }
    if truthy(selection) {
        return selection.cloned();
    }
    let role_override = models.get(override_key);
    if truthy(role_override) {
        return role_override.cloned();
    }
    let om_override = models
        .get("omModelOverride")
        .filter(|value| truthy(Some(*value)));
    let active = models.get("activeOmPackId");
    if !truthy(active) || string_value(active) == Some("custom") {
        return om_override.cloned();
    }
    match packs
        .iter()
        .find(|pack| Some(pack.id) == string_value(active))
    {
        Some(pack) if !pack.model_id.is_empty() => Some(Value::String(pack.model_id.clone())),
        Some(_) => None,
        None => om_override.cloned(),
    }
}

/// The OM keys JS `createMastraCodeAgentController` puts in `globalInitialState` (`index.js`
/// L959-977) from the global settings. `disable_settings_om_seed` is `config.disableSettingsOmSeed`,
/// which skips every key. `packs` is the `getAvailableOmPacks` result for the startup provider
/// access.
pub fn om_global_seed(models: &Obj, packs: &[OmPackChoice], disable_settings_om_seed: bool) -> Obj {
    let mut seed = Obj::new();
    if disable_settings_om_seed {
        return seed;
    }
    for role in [OmRole::Observer, OmRole::Reflector] {
        let (selection_key, model_key) = match role {
            OmRole::Observer => ("observerModelSelection", "observerModelId"),
            OmRole::Reflector => ("reflectorModelSelection", "reflectorModelId"),
        };
        match resolve_om_role_model(models, role, packs) {
            Some(model) => {
                seed.insert(model_key.to_owned(), model.clone());
                seed.insert(selection_key.to_owned(), model);
            }
            None => {
                seed.insert(selection_key.to_owned(), Value::String("auto".to_owned()));
            }
        }
    }
    for (source, target) in [
        ("omObservationThreshold", "observationThreshold"),
        ("omReflectionThreshold", "reflectionThreshold"),
        ("omCavemanObservations", "cavemanObservations"),
    ] {
        if let Some(value) = models.get(source).filter(|value| !value.is_null()) {
            seed.insert(target.to_owned(), value.clone());
        }
    }
    let attachments = models
        .get("omObserveAttachments")
        .filter(|value| !value.is_null())
        .cloned()
        .unwrap_or_else(|| Value::String("auto".to_owned()));
    seed.insert("observeAttachments".to_owned(), attachments);
    seed
}

/// Assembles the JS `initialState` literal.
///
/// `global_seed` is the `globalInitialState` object, `config_initial` is `config?.initialState`,
/// and `config_dir` is the resolved `configDir` (`.mastracode` by default).
pub fn build_initial_state(
    project: &ProjectInfo,
    plugins: &[PluginState],
    global_seed: &Obj,
    config_initial: Option<&Obj>,
    config_dir: &str,
) -> Obj {
    let mut state = Obj::new();
    state.insert(
        "projectPath".to_owned(),
        Value::String(project.root_path.clone()),
    );
    if let Some(name) = &project.name {
        state.insert("projectName".to_owned(), Value::String(name.clone()));
    }
    if let Some(branch) = &project.git_branch {
        state.insert("gitBranch".to_owned(), Value::String(branch.clone()));
    }
    let active = || plugins.iter().filter(|plugin| plugin.active);
    state.insert(
        "pluginSkillPaths".to_owned(),
        string_array(active().flat_map(|plugin| plugin.skill_paths.iter())),
    );
    state.insert(
        "pluginCommandPaths".to_owned(),
        string_array(active().flat_map(|plugin| plugin.command_paths.iter())),
    );
    state.insert(
        "pluginInstructions".to_owned(),
        string_array(active().filter_map(|plugin| plugin.instructions.as_ref())),
    );
    state.insert("yolo".to_owned(), Value::Bool(true));
    for (key, value) in global_seed {
        state.insert(key.clone(), value.clone());
    }
    if let Some(config) = config_initial {
        for (key, value) in config {
            state.insert(key.clone(), value.clone());
        }
    }
    state.insert("configDir".to_owned(), Value::String(config_dir.to_owned()));
    state
}

fn string_array<'a>(items: impl Iterator<Item = &'a String>) -> Value {
    Value::Array(items.map(|item| Value::String(item.clone())).collect())
}

/// The `globalInitialState` the original builds from the loaded settings, once per boot.
///
/// Every new session seeds `initialState` from this snapshot, so the settings are read once at
/// boot, as JS `createMastraCodeAgentController` reads them once per controller. `yolo` and the
/// subagent model keys are always seeded; the OM keys only when `disable_settings_om_seed` is
/// false. The Factory passes `disableSettingsOmSeed: true` (`@mastra/factory` `factory.js`
/// L1229), so it calls with `packs` empty and `disable_settings_om_seed` true.
#[derive(Debug, Clone, PartialEq)]
pub struct BootSnapshot {
    global_seed: Obj,
}

impl BootSnapshot {
    pub fn new(
        settings: &crate::model::Settings,
        packs: &[OmPackChoice],
        disable_settings_om_seed: bool,
    ) -> Self {
        let models = settings
            .doc
            .get("models")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut global_seed = om_global_seed(&models, packs, disable_settings_om_seed);
        global_seed.extend(default_mode_seed(&models));
        let yolo = settings
            .doc
            .get("preferences")
            .and_then(|preferences| preferences.get("yolo"))
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or(Value::Bool(true));
        global_seed.insert("yolo".to_owned(), yolo);
        for (key, value) in subagent_model_seed(
            models
                .get("subagentModels")
                .and_then(Value::as_object)
                .unwrap_or(&Obj::new()),
        ) {
            global_seed.insert(key, value);
        }
        Self { global_seed }
    }

    /// The `globalInitialState` object every session starts from, before its own `initialState`.
    pub fn global_seed(&self) -> &Obj {
        &self.global_seed
    }

    /// The `initialState` literal for one session: project and plugin facts, then this snapshot,
    /// then `config_initial`, then `configDir`.
    pub fn initial_state(
        &self,
        project: &ProjectInfo,
        plugins: &[PluginState],
        config_initial: Option<&Obj>,
        config_dir: &str,
    ) -> Obj {
        build_initial_state(
            project,
            plugins,
            &self.global_seed,
            config_initial,
            config_dir,
        )
    }
}

/// The mode a new session starts in: the `build` mode the builtin packs define first.
const DEFAULT_MODE_ID: &str = "build";

/// The `currentModeId` and `currentModelId` a new session starts with. `modeDefaults.build` from
/// settings wins when it is a non-empty string; otherwise the active builtin pack's build model,
/// falling back to the `openai` pack that `packs.rs` names as the default for `modeDefaults.build`.
fn default_mode_seed(models: &Obj) -> Obj {
    let mut seed = Obj::new();
    seed.insert(
        "currentModeId".to_owned(),
        Value::String(DEFAULT_MODE_ID.to_owned()),
    );
    let configured = string_value(
        models
            .get("modeDefaults")
            .and_then(Value::as_object)
            .and_then(|defaults| defaults.get(DEFAULT_MODE_ID)),
    )
    .filter(|model| !model.is_empty())
    .map(str::to_owned);
    let active_pack =
        string_value(models.get("activeModelPackId")).and_then(crate::packs::get_builtin_mode_pack);
    let model = configured.or_else(|| {
        active_pack
            .or_else(|| crate::packs::get_builtin_mode_pack("openai"))
            .and_then(|(_, pack)| string_value(pack.models.get(DEFAULT_MODE_ID)).map(str::to_owned))
    });
    if let Some(model) = model {
        seed.insert("currentModelId".to_owned(), Value::String(model));
    }
    seed
}
