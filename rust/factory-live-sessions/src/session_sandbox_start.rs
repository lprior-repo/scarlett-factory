//! Port of the sandbox start route `POST /web/user-sessions/:sessionId/sandbox/start` in
//! `routes/source-control-sessions.js`: the controller session is looked up first, and only when
//! absent is it opened (`session_conversation`), then the workspace sandbox is started.
//!
//! The route's auth, permission and controller-availability checks run before this module and
//! are not ported here. A host call's error is the thrown value's message, which the route
//! returns as `error`.

use std::fmt;

use serde_json::{Value, json};

use crate::session_conversation::{
    ConversationController, ConversationLive, open_user_session_conversation,
};

/// The warning the org seed logs when it cannot record the organization. The seed swallows its
/// own failures, so this is the only trace of them.
pub const ORG_SEED_WARNING: &str = "[Factory org seed] Unable to record the session organization.";

const NO_SANDBOX: &str = "This session has no sandbox to start.";
const START_FAILED: &str = "[Factory Sessions] Failed to start session sandbox";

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
    /// Whether the org has a version-control integration, which the workspace sandbox the
    /// route starts is built from. Without one the shipped workspace has no sandbox.
    pub sandbox_available: bool,
}

/// The controller session operations the start needs beyond opening a conversation.
pub trait StartController: ConversationController
where
    Self::Live: StartLive,
{
    /// The live session for `session_id`, or `None` when the controller has none.
    fn get_session(&self, session_id: &str) -> Result<Option<Self::Live>, HostError>;
    /// The memory resource the session's thread lives under. Asked only when the session is
    /// opened, so the thread lookup happens on that path alone.
    fn memory_resource_id(&self, session: &StartSession) -> Result<String, HostError>;
    /// Log the route's failure with the session id, as the route's `console.error` does.
    fn log_error(&self, message: &str, session_id: &str, error: &str);
}

/// One live session: its org state, its project state, and its workspace sandbox.
pub trait StartLive: ConversationLive {
    /// Whether the workspace has a sandbox with a `start` method.
    fn has_sandbox_start(&self) -> bool;
    fn start_sandbox(&self) -> Result<(), HostError>;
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

/// Start the session's sandbox, opening the session first when the controller has none.
pub fn start_sandbox<C: StartController>(controller: &C, session: &StartSession) -> StartOutcome
where
    C::Live: StartLive,
{
    match resolve_and_start(controller, session) {
        Ok(true) => StartOutcome::Started,
        Ok(false) => StartOutcome::NoSandbox,
        Err(error) => {
            controller.log_error(START_FAILED, &session.session_id, &error.0);
            StartOutcome::Failed(error.0)
        }
    }
}

fn resolve_and_start<C: StartController>(
    controller: &C,
    session: &StartSession,
) -> Result<bool, HostError>
where
    C::Live: StartLive,
{
    let live = match controller.get_session(&session.session_id)? {
        Some(live) => live,
        None => {
            let resource_id = controller.memory_resource_id(session)?;
            open_user_session_conversation(controller, session, &resource_id)?
        }
    };
    if !session.sandbox_available || !live.has_sandbox_start() {
        return Ok(false);
    }
    live.start_sandbox()?;
    Ok(true)
}
