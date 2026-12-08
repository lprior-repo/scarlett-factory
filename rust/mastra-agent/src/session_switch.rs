//! Flow of `factory_switch_session_model` (`tools/session-tools.js`), `sessionModel`
//! (`tools/side-sessions.js`) and `resolveSessionThread` (`tools/deliver.js`): the
//! execute order, thread choice, resource fallback and output shapes. The decision
//! wording comes from `session_tools`. Stores, the messaging controller, work-item
//! bindings and the model catalog sit behind `SwitchPorts`.
//! Replay: `tests/session_switch_replay.rs` (fixtures in `tests/fixtures/session_switch.json`).

use serde_json::{Value, json};

use crate::session_tools::{
    ModelCatalog, SessionRow, ToolScope, switch_preflight_error, unrunnable_model_error,
};

/// A live session as the controller reports it (`controller.getSession`).
pub struct LiveSession {
    pub thread_id: Option<String>,
    pub model: Option<String>,
}

/// A thread's stored fields (`controller.queryThreadById`). `current_model_id` is the raw
/// `metadata.currentModelId` value, `Value::Null` when absent.
pub struct ThreadRecord {
    pub resource_id: Option<String>,
    pub current_model_id: Value,
}

/// Dependencies of the switch and session-model reads. Each method names the original
/// call it stands for.
pub trait SwitchPorts {
    /// `sessions.getBySessionId(sessionId)`.
    fn session_row(&self, session_id: &str) -> Option<SessionRow>;
    /// Whether `deps.messaging()` resolves to a controller.
    fn messaging_available(&self) -> bool;
    /// `workItems.findActiveRunBindingForSession(...)?.threadId`; asked only for rows
    /// that have a Factory project.
    fn binding_thread(&self, row: &SessionRow, session_id: &str) -> Option<String>;
    /// `controller.getSession(sessionId)`.
    fn live_session(&self, session_id: &str) -> Option<LiveSession>;
    /// Newest thread id from `listFactorySessionThreads`. That walker belongs to an
    /// unported slice; implementations supply its result for `session_id`.
    fn newest_factory_thread(&self, session_id: &str) -> Option<String>;
    /// `controller.queryThreadById({ threadId })`.
    fn thread_record(&self, thread_id: &str) -> Option<ThreadRecord>;
    /// `sessionModelCatalog(...)`: the models the session may switch to.
    fn model_catalog(
        &self,
        session_id: &str,
        thread_id: &str,
        resource_id: &str,
    ) -> Result<ModelCatalog, String>;
    /// `controller.setThreadModel({ resourceId, threadId, modelId })`; returns `live`. A failed
    /// write is the controller's error, propagated unchanged.
    fn set_thread_model(
        &self,
        resource_id: &str,
        thread_id: &str,
        model_id: &str,
    ) -> Result<bool, String>;
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

/// `resolveSessionThread`: the binding thread (rows with a project), else the live
/// session's thread, else the newest factory thread.
pub fn resolve_session_thread(ports: &impl SwitchPorts, session_id: &str) -> Option<String> {
    let bound = ports
        .session_row(session_id)
        .filter(|row| {
            row.factory_project_id
                .as_deref()
                .is_some_and(|id| !id.is_empty())
        })
        .and_then(|row| non_empty(ports.binding_thread(&row, session_id)));
    if let Some(thread) = bound {
        return Some(thread);
    }
    let current = ports
        .live_session(session_id)
        .and_then(|live| non_empty(live.thread_id));
    current.or_else(|| non_empty(ports.newest_factory_thread(session_id)))
}

/// `sessionModel`: the live session's model, else the persisted `currentModelId` of the
/// resolved thread when it is a non-empty string.
pub fn session_model(ports: &impl SwitchPorts, session_id: &str) -> Option<String> {
    if let Some(model) = non_empty(ports.live_session(session_id).and_then(|live| live.model)) {
        return Some(model);
    }
    let thread = resolve_session_thread(ports, session_id)?;
    match ports.thread_record(&thread)?.current_model_id {
        Value::String(model) if !model.is_empty() => Some(model),
        _ => None,
    }
}

/// `factory_switch_session_model.execute`. Without `model_id` it lists the usable
/// models; with one it checks the catalog and switches the thread's model.
pub fn switch_session_model(
    ports: &impl SwitchPorts,
    scope: &ToolScope,
    session_id: &str,
    model_id: Option<&str>,
) -> Result<Value, String> {
    let row = ports.session_row(session_id);
    if let Some(refusal) = switch_preflight_error(scope, session_id, row.as_ref(), || {
        ports.messaging_available()
    }) {
        return Err(refusal.to_owned());
    }
    let thread_id = resolve_session_thread(ports, session_id)
        .ok_or_else(|| "Session has no conversation thread yet.".to_owned())?;
    let resource_id = ports
        .thread_record(&thread_id)
        .and_then(|thread| thread.resource_id)
        .unwrap_or_else(|| session_id.to_owned());
    let catalog = ports.model_catalog(session_id, &thread_id, &resource_id)?;
    let Some(model_id) = model_id else {
        return Ok(json!({ "sessionId": session_id, "models": catalog.usable }));
    };
    if !catalog.usable.iter().any(|usable| usable == model_id) {
        return Err(unrunnable_model_error(model_id, &catalog));
    }
    let live = ports.set_thread_model(&resource_id, &thread_id, model_id)?;
    Ok(json!({
        "sessionId": session_id,
        "threadId": thread_id,
        "modelId": model_id,
        "live": live,
    }))
}
