use std::collections::BTreeSet;

use serde_json::Value;

use crate::live_sessions::session_access_paths::{
    Addressed, Request, addressed, is_active_runs, is_memory, switches_model,
};
use crate::live_sessions::session_sandbox_start::HostError;

pub const MISMATCH_ERROR: &str = "The query and body must name the same session";
pub const NOT_FOUND_ERROR: &str = "Session not found";
pub const ADMIN_ONLY_ERROR: &str =
    "Only an organization admin can change the model of a session the Factory owns";
pub const OWNER_ONLY_ERROR: &str = "Only the session’s owner can change its model";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Viewer {
    pub user_id: String,
    pub org_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub org_id: String,
    pub user_id: String,
    pub visibility: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    Next {
        resource_context: Option<String>,
        filter_active_runs: bool,
    },
    Reject {
        status: u16,
        error: &'static str,
    },
}

pub trait AccessHost {
    fn auth_enabled(&self) -> bool;
    fn ensure_user(&self) -> Result<(), HostError>;
    fn tenant(&self) -> Option<Viewer>;
    fn is_organization_admin(&self, org_id: &str) -> Result<bool, HostError>;
    fn session_row(&self, session_id: &str) -> Result<Option<SessionRow>, HostError>;
    fn project_in_org(&self, org_id: &str, project_id: &str) -> Result<bool, HostError>;
    fn controller_available(&self) -> bool;
    fn live_resource_id(&self, session_id: &str) -> Result<Option<String>, HostError>;
    fn thread_resource_id(&self, thread_id: &str) -> Result<Option<String>, HostError>;
}

pub fn is_factory_principal_id(user_id: &str) -> bool {
    user_id.starts_with("factory-project:")
}

pub fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

pub fn can_view_source_control_session(session: &SessionRow, viewer: &Viewer) -> bool {
    if session.org_id != viewer.org_id {
        return false;
    }
    session.visibility != "private" || session.user_id == viewer.user_id
}

pub fn can_read_session_resource(session: &SessionRow, resource_id: &str, viewer: &Viewer) -> bool {
    viewer.user_id == session.user_id || resource_id != session.user_id
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilteredRuns {
    pub body: Option<Value>,
    pub check_failures: Vec<(String, String)>,
}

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
