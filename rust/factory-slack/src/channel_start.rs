//! The owner decision of `createChannelSessionStartHook` (slack.js).
//!
//! The hook first returns without doing anything when the factory has no
//! projects, the thread is a `channel:` thread, the session has no source
//! control row, or the source row has no project. Otherwise the owner is the
//! thread's run binding project (when the binding has one) or the source
//! row's project, and the model is resolved in the `run` context when a
//! binding exists and the `session` context when it does not.
//!
//! The state writes, credential priming, model hydration, and setting
//! migration that follow are I/O owned by the session and model slices and
//! are not ported here.

/// The Factory context the model policy is resolved in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelContext {
    Run,
    Session,
}

/// The source-control session row the hook reads for a session id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSession {
    pub factory_project_id: Option<String>,
    pub org_id: String,
    pub user_id: String,
}

/// The thread's run binding, as the caller reads it (`threadRunBinding`).
/// A binding exists whenever the lookup returns a row, even with no project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunBinding {
    pub factory_project_id: Option<String>,
}

/// The owner the session is started for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartOwner {
    pub factory_project_id: String,
    pub org_id: String,
    pub user_id: String,
    pub model_context: ModelContext,
}

/// Why the hook does nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartSkip {
    NoProjects,
    ChannelThread,
    NoSourceControl,
    NoProject,
}

/// Decide whether a Slack channel session starts, and for which owner.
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
