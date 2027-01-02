use serde_json::{Map, Value};

use crate::settings::js::string_value;
use crate::settings::om_packs::OmPackChoice;

pub type Obj = Map<String, Value>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectInfo {
    pub root_path: String,
    pub name: Option<String>,
    pub git_branch: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginState {
    pub active: bool,
    pub skill_paths: Vec<String>,
    pub command_paths: Vec<String>,
    pub instructions: Option<String>,
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OmRole {
    Observer,
    Reflector,
}

pub fn resolve_om_role_model(models: &Obj, role: OmRole, packs: &[OmPackChoice]) -> Option<Value> {
    let (selection_key, override_key) = match role {
        OmRole::Observer => ("observerModelSelection", "observerModelOverride"),
        OmRole::Reflector => ("reflectorModelSelection", "reflectorModelOverride"),
    };
    let selection = models.get(selection_key);
    if string_value(selection) == Some("auto") {
        return None;
    }
    if selection.and_then(crate::non_empty_str).is_some() {
        return selection.cloned();
    }
    let role_override = models.get(override_key);
    if role_override.and_then(crate::non_empty_str).is_some() {
        return role_override.cloned();
    }
    let om_override = models
        .get("omModelOverride")
        .filter(|value| crate::non_empty_str(value).is_some());
    let active = models.get("activeOmPackId");
    if matches!(string_value(active), None | Some("" | "custom")) {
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
    let attachments = match models
        .get("omObserveAttachments")
        .filter(|value| !value.is_null())
    {
        Some(value) => value.clone(),
        None => Value::String("auto".to_owned()),
    };
    seed.insert("observeAttachments".to_owned(), attachments);
    seed
}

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

#[derive(Debug, Clone, PartialEq)]
pub struct BootSnapshot {
    global_seed: Obj,
}

impl BootSnapshot {
    pub fn new(
        settings: &crate::settings::model::Settings,
        packs: &[OmPackChoice],
        disable_settings_om_seed: bool,
    ) -> Self {
        let models = match settings.doc.get("models").and_then(Value::as_object) {
            Some(models) => models.clone(),
            None => Obj::new(),
        };
        let mut global_seed = om_global_seed(&models, packs, disable_settings_om_seed);
        let yolo = settings
            .doc
            .get("preferences")
            .and_then(|preferences| preferences.get("yolo"))
            .filter(|value| !value.is_null());
        if let Some(yolo) = yolo {
            global_seed.insert("yolo".to_owned(), yolo.clone());
        }
        let empty = Obj::new();
        let subagent_models = match models.get("subagentModels").and_then(Value::as_object) {
            Some(models) => models,
            None => &empty,
        };
        for (key, value) in subagent_model_seed(subagent_models) {
            global_seed.insert(key, value);
        }
        Self { global_seed }
    }

    pub fn global_seed(&self) -> &Obj {
        &self.global_seed
    }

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
