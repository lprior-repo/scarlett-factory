#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelContext {
    Run,
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSession {
    pub factory_project_id: Option<String>,
    pub org_id: String,
    pub user_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunBinding {
    pub factory_project_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartOwner {
    pub factory_project_id: String,
    pub org_id: String,
    pub user_id: String,
    pub model_context: ModelContext,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartSkip {
    NoProjects,
    ChannelThread,
    NoSourceControl,
    NoProject,
}

pub fn plan_channel_start(
    has_projects: bool,
    resource_id: &str,
    source: Option<&SourceSession>,
    binding: Option<&RunBinding>,
) -> Result<StartOwner, StartSkip> {
    if !has_projects {
        return Err(StartSkip::NoProjects);
    }
    if resource_id.starts_with("channel:") {
        return Err(StartSkip::ChannelThread);
    }
    let source = source.ok_or(StartSkip::NoSourceControl)?;
    let source_project = source
        .factory_project_id
        .as_deref()
        .filter(|project| !project.is_empty())
        .ok_or(StartSkip::NoProject)?;
    let factory_project_id = binding
        .and_then(|binding| binding.factory_project_id.as_deref())
        .unwrap_or(source_project)
        .to_owned();
    Ok(StartOwner {
        factory_project_id,
        org_id: source.org_id.clone(),
        user_id: source.user_id.clone(),
        model_context: if binding.is_some() {
            ModelContext::Run
        } else {
            ModelContext::Session
        },
    })
}
