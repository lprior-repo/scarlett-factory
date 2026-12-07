//! `applySubagentModel` (`integrations/slack/slack.js`): pin a model on one
//! subagent type of a Slack-created session. Best-effort: a refused model is not
//! an error for the message, it only reports that nothing was applied.
//!
//! The session's `subagents.model.set` is supplied through [`SubagentModels`].
//! The JS `console.warn` on failure is not ported.

/// The session's subagent model setter.
pub trait SubagentModels {
    /// Set the model for one subagent type. `Err` carries the refusal message.
    fn set_model(&self, agent_type: &str, model_id: &str) -> Result<(), String>;
}

/// `true` when the model was applied; `false` when the setter refused it.
pub fn apply_subagent_model(
    models: &impl SubagentModels,
    agent_type: &str,
    model_id: &str,
) -> bool {
    models.set_model(agent_type, model_id).is_ok()
}
