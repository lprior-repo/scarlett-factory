use serde_json::Value;

use crate::run_start::StartError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignalAction {
    Deliver,
    Wake,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalAccepted {
    pub action: SignalAction,
    pub has_output: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    Dispatch(StartError),
    Raw(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndReason {
    Error,
    Aborted,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunError {
    pub message: String,
    pub id: Option<String>,
    pub http_status: Option<i64>,
    pub provider_auth: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    AgentStart,
    AgentEnd(EndReason),
    Error(Option<RunError>),
    OmFailure(Option<String>),
    ToolSuspended {
        tool_name: String,
        tool_call_id: String,
    },
    ToolSuspensionCancelled {
        tool_call_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoApproving {
    Add(String),
    Remove(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KickoffSignal {
    pub message: String,
    pub source_id: String,
    pub dedupe_key: String,
    pub request_context: Value,
}

pub trait RunHost: Send {
    fn now_ms(&self) -> i64;

    fn session_context(&self) -> SessionContext;

    fn next_event(&mut self, within_ms: u64) -> impl Future<Output = Option<WatchEvent>> + Send;

    fn run_still_active(&self) -> bool;

    fn clear_stop_request(&mut self) -> impl Future<Output = Result<(), StartError>> + Send;

    fn send_notification(
        &mut self,
        signal: &KickoffSignal,
    ) -> impl Future<Output = Result<Option<SignalAccepted>, SendError>> + Send;

    fn consume_wake_output(&mut self) -> impl Future<Output = Result<(), String>> + Send;

    fn stop_requested(&mut self) -> impl Future<Output = bool> + Send;

    fn respond_approved(
        &mut self,
        tool_call_id: &str,
        request_context: &Value,
    ) -> impl Future<Output = Result<(), StartError>> + Send;

    fn auto_approving(&mut self, change: AutoApproving);

    fn abort(&mut self);

    fn sleep_ms(&mut self, ms: u64) -> impl Future<Output = ()> + Send;
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionContext {
    pub state: Value,
    pub identity_id: String,
    pub owner_id: String,
    pub model_id: Option<String>,
    pub workspace: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    pub user_id: String,
    pub org_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunBinding {
    pub id: String,
    pub thread_id: String,
    pub session_id: String,
    pub resource_id: String,
}

pub trait SessionSource: Send {
    type Session: RunHost;

    fn prime_credentials(
        &mut self,
        owner: &Owner,
    ) -> impl Future<Output = Result<(), StartError>> + Send;

    fn require_session(
        &mut self,
        binding: &RunBinding,
        owner: &Owner,
    ) -> impl Future<Output = Result<Self::Session, StartError>> + Send;
}
