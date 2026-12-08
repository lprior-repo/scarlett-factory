//! The harness session seam `#dispatchPendingStart` drives (dispatcher.js:2566-2656). The host supplies
//! transport: `session.sendNotificationSignal`, `session.subscribe`, `respondToToolSuspension`, `abort`.
//! This crate owns the sequencing, so the host must not reorder the calls.

use serde_json::Value;

use crate::StartError;

/// The `action` of an accepted notification: `deliver` into the running agent, `wake` an idle one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignalAction {
    Deliver,
    Wake,
    Other(String),
}

/// An accepted notification. `has_output` is whether a `wake` carries an output stream to drain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalAccepted {
    pub action: SignalAction,
    pub has_output: bool,
}

/// A failed send. `Dispatch` passes through unchanged. `Raw` carries an already-sanitized message
/// (`sanitizeDispatchError`) that the kickoff wraps as `notification_delivery_failed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    Dispatch(StartError),
    Raw(String),
}

/// `agent_end.reason`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndReason {
    Error,
    Aborted,
    Other(String),
}

/// A run error (`error` event). `id` is the error's `.id` (only `AGENT_RESUME_ALREADY_CLAIMED` matters).
/// `http_status` is `httpStatus(error) ?? httpStatus(cause)`; `provider_auth` is
/// `(isProviderCallError(e) || isProviderCallError(cause)) && classifyProviderError(...) === "auth"`.
/// The host computes both, since the provider classifiers have no Rust port yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunError {
    pub message: String,
    pub id: Option<String>,
    pub http_status: Option<i64>,
    pub provider_auth: bool,
}

/// The session events `watchRun` subscribes to. `None` payloads mean the event carried no error.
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

/// A change to the dispatcher's shared set of auto-approving tool calls (`#autoApproving`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoApproving {
    Add(String),
    Remove(String),
}

/// The `notification` the kickoff sends (`source:"factory"`, `kind:"run-kickoff"`, `priority:"high"`,
/// `payload:{message}`, `summary:message`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KickoffSignal {
    pub message: String,
    pub source_id: String,
    pub dedupe_key: String,
    pub request_context: Value,
}

/// Everything the kickoff and the run watch need from one live harness session.
///
/// `next_event(within_ms)` waits up to `within_ms` for the next subscribed event and returns `None`
/// on timeout. `within_ms == 0` returns only an already-buffered event. The host buffers events raised
/// during other calls, so the watch sees them in order.
pub trait RunHost: Send {
    fn now_ms(&self) -> i64;

    /// The live session fields `factoryRequestContext` reads (`getState`, `identity`, `model`, `getWorkspace`).
    fn session_context(&self) -> SessionContext;

    fn next_event(&mut self, within_ms: u64) -> impl Future<Output = Option<WatchEvent>> + Send;

    /// `listActiveThreadRuns().some(thread)`.
    fn run_still_active(&self) -> bool;

    /// `storage.clearRunBindingStopRequest`, run before every kickoff send.
    fn clear_stop_request(&mut self) -> impl Future<Output = Result<(), StartError>> + Send;

    /// `session.sendNotificationSignal(…, {ifActive: deliver, ifIdle: wake, requestContext})`.
    /// `Ok(None)` is a notification whose `accepted` promise resolved falsy.
    fn send_notification(
        &mut self,
        signal: &KickoffSignal,
    ) -> impl Future<Output = Result<Option<SignalAccepted>, SendError>> + Send;

    /// `accepted.output.consumeStream()` for a `wake`. `Err` is a sanitized message.
    fn consume_wake_output(&mut self) -> impl Future<Output = Result<(), String>> + Send;

    /// `#runStopRequested(orgId, bindingId)`.
    fn stop_requested(&mut self) -> impl Future<Output = bool> + Send;

    /// `session.respondToToolSuspension({resumeData:{action:"approved"}, toolCallId, requestContext})`.
    fn respond_approved(
        &mut self,
        tool_call_id: &str,
        request_context: &Value,
    ) -> impl Future<Output = Result<(), StartError>> + Send;

    fn auto_approving(&mut self, change: AutoApproving);

    /// `session.abort()`.
    fn abort(&mut self);

    fn sleep_ms(&mut self, ms: u64) -> impl Future<Output = ()> + Send;
}

/// The live session fields `factoryRequestContext` reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionContext {
    pub state: Value,
    pub identity_id: String,
    pub owner_id: String,
    pub model_id: Option<String>,
    pub workspace: Value,
}

/// The owner a binding's session is started under (`startedBy`, `record.orgId`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    pub user_id: String,
    pub org_id: String,
}

/// The binding fields `requireSession` and `factoryRequestContext` read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunBinding {
    pub id: String,
    pub thread_id: String,
    pub session_id: String,
    pub resource_id: String,
}

/// Resolves the live session a binding runs on.
pub trait SessionSource: Send {
    type Session: RunHost;

    /// `#primeCredentials?.({orgId, userId})`.
    fn prime_credentials(
        &mut self,
        owner: &Owner,
    ) -> impl Future<Output = Result<(), StartError>> + Send;

    /// `#requireSession(binding, owner)`: the live session, or `session_unavailable`.
    fn require_session(
        &mut self,
        binding: &RunBinding,
        owner: &Owner,
    ) -> impl Future<Output = Result<Self::Session, StartError>> + Send;
}
