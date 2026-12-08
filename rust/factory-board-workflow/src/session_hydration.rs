//! Session hydration ports: the per-session handle the start coordinator
//! configures after creating or reusing a run session (JS `session.*`).
//! Each capability is its own narrow trait.

use serde_json::Value;

/// `session.thread`: the session's thread, its title and settings.
pub trait SessionThread {
    /// `session.thread.requireId`: the id of the session's thread.
    fn require_id(&self) -> Result<String, String>;

    /// `session.thread.rename`: set the title and whether the thread is pinned.
    fn rename(&self, title: &str, pin: bool) -> Result<(), String>;

    /// `session.thread.setSetting`: store one string setting on the thread.
    fn set_setting(&self, key: &str, value: &str) -> Result<(), String>;
}

/// `session.state`: the session's key/value state object.
pub trait SessionState {
    /// `session.state.get`: the current state object.
    fn get(&self) -> Result<Value, String>;

    /// `session.state.set`: merge the given fields into the state.
    fn set(&self, fields: &Value) -> Result<(), String>;
}

/// `session.model` and `session.mode`: the session's model and the mode
/// defaults it resolves against.
pub trait SessionModel {
    /// `session.mode.resolve`: the mode's defaults, e.g. `defaultModelId`.
    fn resolve_mode(&self) -> Result<Value, String>;

    /// `session.model.switch`: make `model_id` the session's model.
    fn switch(&self, model_id: &str) -> Result<(), String>;
}

/// `session.permissions`: per-tool permission policy.
pub trait SessionPermissions {
    /// `session.permissions.setForTool`: set the policy for one tool.
    fn set_for_tool(&self, tool_name: &str, policy: &str) -> Result<(), String>;
}

/// `session.subagents.model`: the model each subagent type runs on.
pub trait SessionSubagents {
    /// `session.subagents.model.set`: use `model_id` for `agent_type`.
    fn set_model(&self, model_id: &str, agent_type: &str) -> Result<(), String>;
}
