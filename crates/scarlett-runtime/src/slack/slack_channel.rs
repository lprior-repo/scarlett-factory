use serde_json::Value;

use crate::slack::connect::{ProjectDirectory, StoreError};
use crate::slack::event::thread_branch;
use crate::slack::slack_dispatch::{
    AccountKey, AccountLinks, InboundMessage, SenderLink, raw_team_id,
};

const NO_WORKSPACE_ID: &str =
    "No Slack workspace id on the message — the sender cannot be identified";
const CONNECT_SOURCE_CONTROL: &str =
    "Could not start a session: connect source control to this Factory project.";
const LINK_REPOSITORY: &str =
    "Could not start a session: link a repository to this Factory project.";
const CONFLICT: &str = "Could not start a session: this Factory project has repositories from more than one source-control provider.";
const GENERIC: &str = "Could not start a session right now. Please try again later.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelThread<'a> {
    pub id: &'a str,
    pub is_dm: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingRepository {
    Connection,
    Repository,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrimaryRepository {
    Found {
        project_repository_id: String,
        base_branch: String,
    },
    Missing(MissingRepository),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Org,
    Private,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSession {
    pub session_id: String,
    pub project_repository_id: String,
    pub factory_project_id: String,
    pub org_id: String,
    pub user_id: String,
    pub branch: String,
    pub base_branch: String,
    pub visibility: Visibility,
}

pub trait SourceControl {
    fn has_connections(&self, org_id: &str, factory_project_id: &str) -> Result<bool, StoreError>;
    fn has_linked_repository(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> Result<bool, StoreError>;
    fn primary_repository(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> Result<PrimaryRepository, StoreError>;
    fn session_for_branch(
        &self,
        factory_project_id: &str,
        user_id: &str,
        branch: &str,
    ) -> Result<Option<String>, StoreError>;
    fn create_session(&self, session: &NewSession) -> Result<String, StoreError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelResource {
    pub resource_id: String,
    pub started_session: Option<String>,
}

#[must_use]
pub fn resolve_channel_thread_id<'a>(
    resource: &'a ChannelResource,
    default_thread_id: &'a str,
) -> &'a str {
    resource
        .started_session
        .as_deref()
        .unwrap_or(default_thread_id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelError {
    Rejected(String),
    SessionStart(String),
}

impl From<StoreError> for ChannelError {
    fn from(_: StoreError) -> Self {
        Self::SessionStart(GENERIC.to_owned())
    }
}

pub fn resolve_channel_resource_id(
    platform: &str,
    thread: &ChannelThread<'_>,
    message: &InboundMessage,
    accounts: Option<&dyn AccountLinks>,
    projects: Option<&dyn ProjectDirectory>,
    sources: &[&dyn SourceControl],
    new_session_id: impl FnOnce() -> String,
) -> Result<ChannelResource, ChannelError> {
    let chat_only = || ChannelResource {
        resource_id: format!("channel:{}", thread.id),
        started_session: None,
    };
    let (Some(accounts), Some(projects)) = (accounts, projects) else {
        return Ok(chat_only());
    };
    if sources.is_empty() || message.author_user_id.is_empty() {
        return Ok(chat_only());
    }
    let team = raw_team_id(&message.raw)
        .ok_or_else(|| ChannelError::Rejected(NO_WORKSPACE_ID.to_owned()))?;
    let sender = message.author_user_id.as_str();
    let key = AccountKey {
        platform: platform.to_owned(),
        external_team_id: team.to_owned(),
        external_user_id: sender.to_owned(),
    };
    let link = accounts.get_account_link(&key)?.ok_or_else(|| {
        ChannelError::Rejected(format!(
            "Slack sender {sender} is not linked to a Factory account"
        ))
    })?;
    let org_id = link.org_id.as_deref().unwrap_or("");
    let factory = pick_factory(&link, org_id, projects)?.ok_or_else(|| {
        ChannelError::Rejected(format!(
            "Linked Slack sender {sender} has no Factory project"
        ))
    })?;
    place_session(thread, &link, org_id, &factory, sources, new_session_id)
}

fn pick_factory(
    link: &SenderLink,
    org_id: &str,
    projects: &dyn ProjectDirectory,
) -> Result<Option<String>, StoreError> {
    if let Some(default) = link
        .default_factory_project_id
        .as_deref()
        .filter(|id| !id.is_empty())
    {
        let known = projects.get(org_id, &Value::String(default.to_owned()))?;
        if known {
            return Ok(Some(default.to_owned()));
        }
    }
    if org_id.is_empty() {
        return Ok(None);
    }
    let factories = projects.list_ids(org_id)?;
    Ok(match factories.as_slice() {
        [only] if !only.is_empty() => Some(only.clone()),
        _ => None,
    })
}

fn linked_source<'a>(
    sources: &[&'a dyn SourceControl],
    org_id: &str,
    factory: &str,
) -> Result<&'a dyn SourceControl, ChannelError> {
    let mut linked = Vec::new();
    for source in sources {
        if source.has_linked_repository(org_id, factory)? {
            linked.push(*source);
        }
    }
    if linked.len() > 1 {
        return Err(ChannelError::SessionStart(CONFLICT.to_owned()));
    }
    let Some(source) = linked.first().copied() else {
        let mut any_connection = false;
        for source in sources {
            any_connection |= source.has_connections(org_id, factory)?;
        }
        let message = if any_connection {
            LINK_REPOSITORY
        } else {
            CONNECT_SOURCE_CONTROL
        };
        return Err(ChannelError::SessionStart(message.to_owned()));
    };
    Ok(source)
}

fn primary_repository_for(
    source: &dyn SourceControl,
    org_id: &str,
    factory: &str,
) -> Result<(String, String), ChannelError> {
    match source.primary_repository(org_id, factory)? {
        PrimaryRepository::Found {
            project_repository_id,
            base_branch,
        } => Ok((project_repository_id, base_branch)),
        PrimaryRepository::Missing(MissingRepository::Connection) => Err(
            ChannelError::SessionStart(CONNECT_SOURCE_CONTROL.to_owned()),
        ),
        PrimaryRepository::Missing(MissingRepository::Repository) => {
            Err(ChannelError::SessionStart(LINK_REPOSITORY.to_owned()))
        }
    }
}

fn place_session(
    thread: &ChannelThread<'_>,
    link: &SenderLink,
    org_id: &str,
    factory: &str,
    sources: &[&dyn SourceControl],
    new_session_id: impl FnOnce() -> String,
) -> Result<ChannelResource, ChannelError> {
    let source = linked_source(sources, org_id, factory)?;
    let (project_repository_id, base_branch) = primary_repository_for(source, org_id, factory)?;
    let branch = thread_branch(thread.id);
    let resource_id = if thread.is_dm {
        link.user_id.clone()
    } else {
        factory.to_owned()
    };
    if let Some(existing) = source.session_for_branch(factory, &link.user_id, &branch)? {
        return Ok(ChannelResource {
            resource_id,
            started_session: Some(existing),
        });
    }
    let session = NewSession {
        session_id: new_session_id(),
        project_repository_id,
        factory_project_id: factory.to_owned(),
        org_id: org_id.to_owned(),
        user_id: link.user_id.clone(),
        branch,
        base_branch,
        visibility: if thread.is_dm {
            Visibility::Private
        } else {
            Visibility::Org
        },
    };
    let created = source.create_session(&session)?;
    Ok(ChannelResource {
        resource_id,
        started_session: Some(created),
    })
}
