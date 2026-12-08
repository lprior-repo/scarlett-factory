//! Port of the `initialState` object built in `createMastraCodeAgentController`
//! (`@mastra/code-sdk/dist/index.js`). The object is pure given the project facts, the loaded
//! plugin states, the global seed and the caller's `config.initialState`.
//!
//! JS object spread order is preserved: project and plugin keys, then the global seed, then the
//! caller's `config.initialState`, then `configDir` (which always wins).

use serde_json::{Map, Value};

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
