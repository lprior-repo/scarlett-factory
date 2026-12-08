//! Port of `createSessionAccessGuard` and the pure helpers of `routes/session-access.js`: who may
//! read, drive or re-model a session, and which resource a memory request is bound to. HTTP framing
//! (the context, the response object, the `next()` call) stays with the host; the host answers
//! [`Gate`] and, for the controller-wide active-runs list, calls [`filter_active_runs`].
//!
//! Denials answer 404 so ids do not leak existence. A teammate who may see a session but changes its
//! model or thinking level gets 403, unless the Factory owns the session and they are an org admin.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::session_access_paths::{
    Addressed, Request, addressed, is_active_runs, is_memory, switches_model,
};
use crate::session_sandbox_start::HostError;

pub const MISMATCH_ERROR: &str = "The query and body must name the same session";
pub const NOT_FOUND_ERROR: &str = "Session not found";
pub const ADMIN_ONLY_ERROR: &str =
    "Only an organization admin can change the model of a session the Factory owns";
pub const OWNER_ONLY_ERROR: &str = "Only the session’s owner can change its model";

/// The signed-in tenant a request runs as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Viewer {
    pub user_id: String,
    pub org_id: String,
}

/// The session row fields the guard reads. `visibility` is `"private"` or `"org"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub org_id: String,
    pub user_id: String,
    pub visibility: String,
}

/// What the guard tells the host to do with the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    /// Call the handler. `resource_context` is the memory resource to bind the request to, and
    /// `filter_active_runs` says the response must pass through [`filter_active_runs`].
    Next {
        resource_context: Option<String>,
        filter_active_runs: bool,
    },
    /// Answer with this status and error message without calling the handler.
    Reject { status: u16, error: &'static str },
}

/// Everything the guard and active-runs filter read from the host.
pub trait AccessHost {
    fn auth_enabled(&self) -> bool;
    fn ensure_user(&self) -> Result<(), HostError>;
    fn tenant(&self) -> Option<Viewer>;
    fn is_organization_admin(&self, org_id: &str) -> Result<bool, HostError>;
    fn session_row(&self, session_id: &str) -> Result<Option<SessionRow>, HostError>;
    fn project_in_org(&self, org_id: &str, project_id: &str) -> Result<bool, HostError>;
    /// Whether the agent controller is running; without it a session's resource is its own id.
    fn controller_available(&self) -> bool;
    /// The resource of a session the controller has materialized, `None` when it is not live.
    fn live_resource_id(&self, session_id: &str) -> Result<Option<String>, HostError>;
    /// The resource of a stored thread, `None` when there is no such thread.
    fn thread_resource_id(&self, thread_id: &str) -> Result<Option<String>, HostError>;
}

/// Whether a session row is an organization-owned session, from its owner's point of view.
/// The `userId` prefix marks a session the Factory owns.
pub fn is_factory_principal_id(user_id: &str) -> bool {
    user_id.starts_with("factory-project:")
}

/// The UUID shape `UUID_PATTERN` accepts: 8-4-4-4-12 hex digits.
pub fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// Whether the viewer may read or drive a session: same org, and the owner when it is private.
pub fn can_view_source_control_session(session: &SessionRow, viewer: &Viewer) -> bool {
    if session.org_id != viewer.org_id {
        return false;
    }
    session.visibility != "private" || session.user_id == viewer.user_id
}

/// Whether the viewer may read a session's conversation on `resource_id`. A session on its owner's
/// memory is the owner's alone, whatever its row says.
pub fn can_read_session_resource(session: &SessionRow, resource_id: &str, viewer: &Viewer) -> bool {
    viewer.user_id == session.user_id || resource_id != session.user_id
}

/// Whether the viewer may change the model and thinking level of `session`. Its owner may; the
/// Factory's sessions are changed by an org admin; anyone else may not.
pub fn can_switch_session_model(
    host: &impl AccessHost,
    session: &SessionRow,
    viewer: &Viewer,
) -> Result<bool, HostError> {
    if session.user_id == viewer.user_id {
        return Ok(true);
    }
    if !is_factory_principal_id(&session.user_id) {
        return Ok(false);
    }
    host.is_organization_admin(&session.org_id)
}

fn switch_error(session: &SessionRow) -> &'static str {
    if is_factory_principal_id(&session.user_id) {
        ADMIN_ONLY_ERROR
    } else {
        OWNER_ONLY_ERROR
    }
}

/// The resource a live or stored session runs on. Without a controller, or for an unknown session,
/// that is the session's own id.
fn session_resource_id(host: &impl AccessHost, session_id: &str) -> Result<String, HostError> {
    if !host.controller_available() {
        return Ok(session_id.to_owned());
    }
    if let Some(resource) = host.live_resource_id(session_id)? {
        return Ok(resource);
    }
    Ok(host
        .thread_resource_id(session_id)?
        .unwrap_or_else(|| session_id.to_owned()))
}

/// Whether the viewer may reach a resource: their own user id, a session they may view, or a Factory
/// project in their organization.
pub fn can_reach_resource(
    host: &impl AccessHost,
    resource_id: &str,
    viewer: &Viewer,
) -> Result<bool, HostError> {
    if resource_id == viewer.user_id {
        return Ok(true);
    }
    if let Some(session) = host.session_row(resource_id)? {
        return Ok(can_view_source_control_session(&session, viewer));
    }
    if viewer.org_id.is_empty() || !is_uuid(resource_id) {
        return Ok(false);
    }
    host.project_in_org(&viewer.org_id, resource_id)
}

fn can_reach_session(
    host: &impl AccessHost,
    session_id: &str,
    viewer: &Viewer,
) -> Result<bool, HostError> {
    if let Some(session) = host.session_row(session_id)?
        && !can_view_source_control_session(&session, viewer)
    {
        return Ok(false);
    }
    let resource = session_resource_id(host, session_id)?;
    if resource == session_id {
        return Ok(true);
    }
    can_reach_resource(host, &resource, viewer)
}

fn reject(status: u16, error: &'static str) -> Gate {
    Gate::Reject { status, error }
}

/// Whether every session id in `ids` is reachable by `viewer`.
fn all_sessions_reachable(
    host: &impl AccessHost,
    ids: &[String],
    viewer: &Viewer,
) -> Result<bool, HostError> {
    for id in ids {
        if !can_reach_session(host, id, viewer)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether every resource id in `ids` is reachable by `viewer`.
fn all_resources_reachable(
    host: &impl AccessHost,
    ids: &[String],
    viewer: &Viewer,
) -> Result<bool, HostError> {
    for id in ids {
        if !can_reach_resource(host, id, viewer)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether the viewer may change the model of every existing session in `ids`.
fn may_switch_all(
    host: &impl AccessHost,
    ids: &[String],
    viewer: &Viewer,
) -> Result<Option<&'static str>, HostError> {
    for id in ids {
        if let Some(session) = host.session_row(id)?
            && !can_switch_session_model(host, &session, viewer)?
        {
            return Ok(Some(switch_error(&session)));
        }
    }
    Ok(None)
}

/// The access decision for one request, following the order of the JS guard.
pub fn guard(host: &impl AccessHost, request: &Request<'_>) -> Result<Gate, HostError> {
    let next = |resource_context, filter_active_runs| Gate::Next {
        resource_context,
        filter_active_runs,
    };
    if !host.auth_enabled() {
        return Ok(next(None, false));
    }
    let Some(target) = addressed(request) else {
        return Ok(reject(400, MISMATCH_ERROR));
    };
    let memory = is_memory(request.path);
    let active_runs = request.method == "GET" && is_active_runs(request.path);
    if is_untargeted(&target) && !memory && !active_runs {
        return Ok(next(None, false));
    }
    host.ensure_user()?;
    let Some(viewer) = host.tenant() else {
        return Ok(reject(404, NOT_FOUND_ERROR));
    };
    if !all_sessions_reachable(host, &target.session_ids, &viewer)?
        || !all_resources_reachable(host, &target.resource_ids, &viewer)?
    {
        return Ok(reject(404, NOT_FOUND_ERROR));
    }
    if switches_model(request)
        && let Some(error) = may_switch_all(host, &target.session_ids, &viewer)?
    {
        return Ok(reject(403, error));
    }
    let resource_context = memory.then(|| {
        target
            .resource_ids
            .first()
            .cloned()
            .unwrap_or(viewer.user_id)
    });
    Ok(next(resource_context, active_runs))
}

fn is_untargeted(target: &Addressed) -> bool {
    target.session_ids.is_empty() && target.resource_ids.is_empty()
}

/// The active-runs list after filtering, with the resources whose access check failed. A failed
/// check hides that resource's runs, and the host logs each failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilteredRuns {
    /// The body with unreachable runs dropped, `None` when the body stays as it was.
    pub body: Option<Value>,
    pub check_failures: Vec<(String, String)>,
}

/// First phase of the active-runs check: every resource's session row, in first-seen order. A
/// resource that is the viewer's own id is reachable without a lookup; one with no session row is
/// returned for the project phase.
fn session_phase<'a>(
    host: &impl AccessHost,
    viewer: &Viewer,
    ids: &[&'a str],
    reachable: &mut BTreeSet<&'a str>,
    failures: &mut Vec<(String, String)>,
) -> Vec<&'a str> {
    let mut pending = Vec::new();
    for &id in ids {
        if id == viewer.user_id {
            reachable.insert(id);
            continue;
        }
        match host.session_row(id) {
            Ok(Some(session)) => {
                if can_view_source_control_session(&session, viewer) {
                    reachable.insert(id);
                }
            }
            Ok(None) => pending.push(id),
            Err(error) => failures.push((id.to_owned(), error.0)),
        }
    }
    pending
}

/// Second phase: whether a resource with no session row is a Factory project in the viewer's org.
fn project_in_org_reachable(
    host: &impl AccessHost,
    viewer: &Viewer,
    id: &str,
) -> Result<bool, HostError> {
    if viewer.org_id.is_empty() || !is_uuid(id) {
        return Ok(false);
    }
    host.project_in_org(&viewer.org_id, id)
}

/// Drops runs on resources `viewer` cannot reach from a successful active-runs response body.
pub fn filter_active_runs(
    host: &impl AccessHost,
    viewer: &Viewer,
    ok: bool,
    body: &Value,
) -> FilteredRuns {
    let unchanged = FilteredRuns {
        body: None,
        check_failures: Vec::new(),
    };
    if !ok {
        return unchanged;
    }
    let Some(runs) = body.get("runs").and_then(Value::as_array) else {
        return unchanged;
    };
    let mut ids: Vec<&str> = Vec::new();
    for id in runs
        .iter()
        .filter_map(|run| run.get("resourceId")?.as_str())
    {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let mut reachable = BTreeSet::new();
    let mut check_failures = Vec::new();
    let pending = session_phase(host, viewer, &ids, &mut reachable, &mut check_failures);
    for id in pending {
        match project_in_org_reachable(host, viewer, id) {
            Ok(true) => {
                reachable.insert(id);
            }
            Ok(false) => {}
            Err(error) => check_failures.push((id.to_owned(), error.0)),
        }
    }
    let kept: Vec<Value> = runs
        .iter()
        .filter(|run| {
            run.get("resourceId")
                .and_then(Value::as_str)
                .is_none_or(|id| reachable.contains(id))
        })
        .cloned()
        .collect();
    let body = (kept.len() != runs.len()).then(|| {
        let mut filtered = body.as_object().cloned().unwrap_or_default();
        filtered.insert("runs".to_owned(), Value::Array(kept));
        Value::Object(filtered)
    });
    FilteredRuns {
        body,
        check_failures,
    }
}
