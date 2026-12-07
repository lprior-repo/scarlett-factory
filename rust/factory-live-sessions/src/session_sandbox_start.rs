//! Port of the sandbox start route `POST /web/user-sessions/:sessionId/sandbox/start` in
//! `routes/source-control-sessions.js`, with its `startUserSessionConversation`: the controller
//! session is looked up first, and only when absent is it created (memory resource, org seed,
//! project state), then the workspace sandbox is started.
//!
//! The route's auth, permission and controller-availability checks run before this module and
//! are not ported here. A host call's error is the thrown value's message, which the route
//! returns as `error`.

use std::fmt;

use serde_json::{Map, Value, json};

use crate::org_seed::{SessionOrgStore, seed_session_org};

/// The warning the org seed logs when it cannot record the organization. The seed swallows its
/// own failures, so this is the only trace of them.
pub const ORG_SEED_WARNING: &str = "[Factory org seed] Unable to record the session organization.";

const NO_SANDBOX: &str = "This session has no sandbox to start.";

/// A host failure, carrying the message the route returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostError(pub String);

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HostError {}

/// The session fields the start reads. An empty project id or repository id counts as absent,
/// as the JS truthiness checks do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartSession {
    pub session_id: String,
    pub org_id: String,
    pub user_id: String,
    pub factory_project_id: Option<String>,
    pub project_repository_id: Option<String>,
}

/// The controller session operations the start needs.
pub trait StartController {
    type Live: StartLive;

    /// The live session for `session_id`, or `None` when the controller has none.
    fn get_session(&self, session_id: &str) -> Result<Option<Self::Live>, HostError>;
    /// The memory resource the session's thread lives under. Asked only when the session is
    /// created, so the thread lookup happens on that path alone.
    fn memory_resource_id(&self, session: &StartSession) -> Result<String, HostError>;
    /// Create the session on its thread, with the tenant user in the request context.
    fn create_session(
        &self,
        session: &StartSession,
        resource_id: &str,
    ) -> Result<Self::Live, HostError>;
    /// Log a warning. The message and the error text are passed separately.
    fn warn(&self, message: &str, error: &str);
}

/// One live session: its org state, its project state, and its workspace sandbox.
pub trait StartLive: SessionOrgStore<Error = HostError> {
    /// Whether the workspace has a sandbox with a `start` method.
    fn has_sandbox_start(&self) -> bool;
    fn start_sandbox(&self) -> Result<(), HostError>;
    /// Merge `updates` into the session state (`live.state.set`).
    fn set_state(&mut self, updates: Map<String, Value>) -> Result<(), HostError>;
}

/// What the route returns for a start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartOutcome {
    Started,
    NoSandbox,
    Failed(String),
}

impl StartOutcome {
    /// The HTTP status and JSON body the route returns for this outcome.
    pub fn response(&self) -> (u16, Value) {
        match self {
            Self::Started => (200, json!({ "started": true })),
            Self::NoSandbox => (409, json!({ "error": NO_SANDBOX })),
            Self::Failed(message) => (500, json!({ "error": message })),
        }
    }
}

/// Start the session's sandbox, creating the session first when the controller has none.
pub fn start_sandbox<C: StartController>(controller: &C, session: &StartSession) -> StartOutcome {
    match resolve_and_start(controller, session) {
        Ok(true) => StartOutcome::Started,
        Ok(false) => StartOutcome::NoSandbox,
        Err(error) => StartOutcome::Failed(error.0),
    }
}

fn resolve_and_start<C: StartController>(
    controller: &C,
    session: &StartSession,
) -> Result<bool, HostError> {
    let live = match controller.get_session(&session.session_id)? {
        Some(live) => live,
        None => {
            let resource_id = controller.memory_resource_id(session)?;
            create_user_session_conversation(controller, session, &resource_id)?
        }
    };
    if !live.has_sandbox_start() {
        return Ok(false);
    }
    live.start_sandbox()?;
    Ok(true)
}

/// `startUserSessionConversation`: create the session, seed its org (a failure only warns),
/// then write the project keys when the session has a project.
fn create_user_session_conversation<C: StartController>(
    controller: &C,
    session: &StartSession,
    resource_id: &str,
) -> Result<C::Live, HostError> {
    let mut live = controller.create_session(session, resource_id)?;
    if let Err(error) = seed_session_org(&mut live, Some(&session.org_id)) {
        controller.warn(ORG_SEED_WARNING, &error.0);
    }
    if let Some(updates) = project_updates(session) {
        live.set_state(updates)?;
    }
    Ok(live)
}

fn project_updates(session: &StartSession) -> Option<Map<String, Value>> {
    let project = non_empty(session.factory_project_id.as_deref())?;
    let mut updates = Map::new();
    updates.insert(
        "factoryProjectId".to_owned(),
        Value::String(project.to_owned()),
    );
    if let Some(repository) = non_empty(session.project_repository_id.as_deref()) {
        updates.insert(
            "projectRepositoryId".to_owned(),
            Value::String(repository.to_owned()),
        );
    }
    Some(updates)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}
