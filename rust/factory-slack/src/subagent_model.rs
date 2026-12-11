pub const SUBAGENT_TYPES: [&str; 3] = ["explore", "plan", "execute"];

pub trait SubagentModels {
    fn set_model(&self, agent_type: &str, model_id: &str) -> Result<(), String>;
}

pub trait SubagentSettings {
    fn get_pinned(&self, agent_type: &str) -> Option<String>;
    fn set_pinned(&self, agent_type: &str, model_id: &str) -> Result<(), String>;
}

pub fn apply_subagent_model(
    models: &impl SubagentModels,
    agent_type: &str,
    model_id: &str,
) -> bool {
    models.set_model(agent_type, model_id).is_ok()
}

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
