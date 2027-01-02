pub mod api;
mod common;
pub mod sandbox;
pub mod skills;
pub mod terminal;
mod terminal_emulator;
mod terminal_view;
pub mod workspace;
pub mod workspace_actions;

#[cfg(test)]
mod catalog_tests;
#[cfg(test)]
mod regression;
#[cfg(test)]
mod tests;

use std::fmt::{self, Display};
use std::sync::Arc;

pub use api::{
    HttpSandboxApi, HttpWorkspaceApi, SkillSearchResult, WorkspaceFile, WorkspaceSearchHit,
    WorkspaceSearchKind, WorkspaceSearchResult,
};
pub use common::{empty_state, error_state, loading_state, status_pill};
pub use sandbox::SandboxScreen;
pub use sandbox::{
    Sandbox, SandboxDetails, SandboxFileEntry, SandboxResources, SandboxRuntime, SandboxService,
    SandboxStatus, VncPreview,
};
pub use terminal::{BrowserTerminal, TerminalEvent, TerminalScreen, UnavailableTerminal};
pub use workspace::WorkspaceScreen;
pub use workspace::{Workspace, WorkspaceInfo, WorkspaceItem};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientError {
    pub status: Option<u16>,
    pub message: Option<String>,
}

impl ClientError {
    pub fn http(status: u16, message: Option<String>) -> Self {
        Self {
            status: Some(status),
            message,
        }
    }

    pub fn transport(message: String) -> Self {
        Self {
            status: None,
            message: Some(message),
        }
    }

    pub fn description(&self, fallback: &str) -> String {
        self.message
            .clone()
            .filter(|message| !message.is_empty())
            .unwrap_or_else(|| fallback.to_owned())
    }
}

impl Display for ClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.message, self.status) {
            (Some(message), Some(status)) => write!(formatter, "{message} ({status})"),
            (Some(message), None) => formatter.write_str(message),
            (None, Some(status)) => write!(formatter, "Request failed with HTTP {status}"),
            (None, None) => formatter.write_str("Request failed"),
        }
    }
}

#[derive(Clone)]
pub struct Registration {
    pub sandbox: Arc<dyn api::SandboxApi>,
    pub workspace: Arc<dyn api::WorkspaceApi>,
    pub terminal: Arc<dyn terminal::TerminalApi>,
    pub project_id: Option<String>,
}

impl PartialEq for Registration {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.sandbox, &other.sandbox)
            && Arc::ptr_eq(&self.workspace, &other.workspace)
            && Arc::ptr_eq(&self.terminal, &other.terminal)
    }
}

pub fn registration(
    sandbox: Arc<dyn api::SandboxApi>,
    workspace: Arc<dyn api::WorkspaceApi>,
    terminal: Arc<dyn terminal::TerminalApi>,
    project_id: Option<String>,
) -> Registration {
    Registration {
        sandbox,
        workspace,
        terminal,
        project_id,
    }
}

pub fn project_registration(
    sandbox: Arc<dyn api::SandboxApi>,
    workspace: Arc<dyn api::WorkspaceApi>,
    terminal: Arc<dyn terminal::TerminalApi>,
    project_id: impl Into<String>,
) -> Registration {
    Registration {
        sandbox,
        workspace,
        terminal,
        project_id: Some(project_id.into()),
    }
}

pub mod routes {
    pub const SANDBOX: &str = "/workflows/:workflow_id/runs/:run_id/sandbox?:mode";
    pub const TERMINAL: &str = "/workflows/:workflow_id/runs/:run_id/terminal?:project";
    pub const TERMINAL_FULL: &str = "/workflows/:workflow_id/runs/:run_id/terminal/full?:project";
    pub const WORKSPACES: &str = "/factories/:project_id/workspaces?:file";
    pub const WORKSPACE: &str = "/factories/:project_id/workspaces/:workspace_id?:file";

    pub fn sandbox_path(
        workflow_id: &str,
        run_id: &str,
        mode: super::sandbox::SandboxMode,
    ) -> String {
        format!(
            "/workflows/{}/runs/{}/sandbox{}",
            super::api::encode(workflow_id),
            super::api::encode(run_id),
            super::sandbox::mode_query(mode)
        )
    }

    pub fn terminal_path(workflow_id: &str, run_id: &str) -> String {
        format!(
            "/workflows/{}/runs/{}/terminal",
            super::api::encode(workflow_id),
            super::api::encode(run_id)
        )
    }

    pub fn terminal_full_path(workflow_id: &str, run_id: &str, project_id: Option<&str>) -> String {
        let mut path = format!(
            "/workflows/{}/runs/{}/terminal/full",
            super::api::encode(workflow_id),
            super::api::encode(run_id)
        );
        if let Some(project_id) = project_id {
            path.push_str("?project=");
            path.push_str(&super::api::encode(project_id));
        }
        path
    }

    pub fn workspace_path(
        project_id: &str,
        workspace_id: Option<&str>,
        file: Option<&str>,
    ) -> String {
        let mut path = format!("/factories/{}/workspaces", super::api::encode(project_id));
        if let Some(id) = workspace_id {
            path.push('/');
            path.push_str(&super::api::encode(id));
        }
        if let Some(file) = file {
            path.push_str("?file=");
            path.push_str(&super::api::encode(file));
        }
        path
    }
}
