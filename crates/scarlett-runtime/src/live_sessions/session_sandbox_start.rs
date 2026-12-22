use std::fmt;

use serde_json::{Value, json};

use crate::live_sessions::session_conversation::{
    ConversationController, ConversationLive, open_user_session_conversation,
};

pub const ORG_SEED_WARNING: &str = "[Factory org seed] Unable to record the session organization.";

const NO_SANDBOX: &str = "This session has no sandbox to start.";
const START_FAILED: &str = "[Factory Sessions] Failed to start session sandbox";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostError(pub String);

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HostError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartSession {
    pub session_id: String,
    pub org_id: String,
    pub user_id: String,
    pub factory_project_id: Option<String>,
    pub project_repository_id: Option<String>,
    pub sandbox_available: bool,
}

pub trait StartController: ConversationController
where
    Self::Live: StartLive,
{
    fn get_session(&self, session_id: &str) -> Result<Option<Self::Live>, HostError>;
    fn memory_resource_id(&self, session: &StartSession) -> Result<String, HostError>;
    fn log_error(&self, message: &str, session_id: &str, error: &str);
}

pub trait StartLive: ConversationLive {
    fn has_sandbox_start(&self) -> bool;
    fn start_sandbox(&self) -> Result<(), HostError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartOutcome {
    Started,
    NoSandbox,
    Failed(String),
}

impl StartOutcome {
    pub fn response(&self) -> (u16, Value) {
        match self {
            Self::Started => (200, json!({ "started": true })),
            Self::NoSandbox => (409, json!({ "error": NO_SANDBOX })),
            Self::Failed(message) => (500, json!({ "error": message })),
        }
    }
}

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
