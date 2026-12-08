//! `applySubagentModel` and the subagent pinning tail of
//! `createChannelSessionStartHook` (`integrations/slack/slack.js`).
//!
//! `applySubagentModel` pins a model on one subagent type of a Slack-created
//! session. It is best-effort: a refused model is not an error for the message,
//! it only reports that nothing was applied.
//!
//! The session's `subagents.model.set` is supplied through [`SubagentModels`]
//! and the thread's `slackSubagentModelId_<type>` settings through
//! [`SubagentSettings`]. The JS `console.warn` on failure is not ported.

/// The subagent types the hook pins a model for, in the order the hook visits them.
pub const SUBAGENT_TYPES: [&str; 3] = ["explore", "plan", "execute"];

/// The session's subagent model setter.
pub trait SubagentModels {
    /// Set the model for one subagent type. `Err` carries the refusal message.
    fn set_model(&self, agent_type: &str, model_id: &str) -> Result<(), String>;
}

/// The thread settings that remember a pinned subagent model.
pub trait SubagentSettings {
    /// The pinned model for one subagent type, when one is stored.
    fn get_pinned(&self, agent_type: &str) -> Option<String>;
    /// Store the pinned model for one subagent type. `Err` is the storage failure.
    fn set_pinned(&self, agent_type: &str, model_id: &str) -> Result<(), String>;
}

/// `true` when the model was applied; `false` when the setter refused it.
pub fn apply_subagent_model(
    models: &impl SubagentModels,
    agent_type: &str,
    model_id: &str,
) -> bool {
    models.set_model(agent_type, model_id).is_ok()
}

/// The hook's hydrated branch: apply the selected model to every subagent type,
/// and pin it in the thread settings only where the setter accepted it. A
/// storage failure stops the loop and is returned, as the JS `await` throws.
pub fn pin_subagent_models(
    models: &impl SubagentModels,
    settings: &impl SubagentSettings,
    selected_model_id: Option<&str>,
) -> Result<(), String> {
    let Some(model_id) = selected_model_id else {
        return Ok(());
    };
    for agent_type in SUBAGENT_TYPES {
        if apply_subagent_model(models, agent_type, model_id) {
            settings.set_pinned(agent_type, model_id)?;
        }
    }
    Ok(())
}

/// The hook's migrated branch: re-apply each pinned model. Nothing is stored
/// again, and a refusal is ignored.
pub fn reapply_pinned_subagent_models(
    models: &impl SubagentModels,
    settings: &impl SubagentSettings,
) {
    for agent_type in SUBAGENT_TYPES {
        if let Some(model_id) = settings.get_pinned(agent_type) {
            apply_subagent_model(models, agent_type, &model_id);
        }
    }
}
