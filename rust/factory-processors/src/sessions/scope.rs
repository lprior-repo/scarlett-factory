//! Port of `tools/scope.js` `resolveFactoryToolScope`, for the fields the sessions processor reads.
//!
//! The adapter resolves the request context and the caller before this runs; this module applies
//! the dist's checks to what it is given. A worker session (one that has an origin, or an active
//! or revoked run binding) acts as its own row's owner; any other session acts as the caller.

use mastra_sessions::memory_resource::is_worker_session;
use mastra_sessions::{SessionIdentity, Visibility};

use super::store::{SessionRow, SessionsStore};
use crate::js::Thrown;

/// The caller as `resolveFactoryToolScope` sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// A Slack sender whose org differs from the authenticated user's: the dist returns no scope.
    Refused,
    /// Auth is on and no user id and org could be resolved: the dist carries `caller = null`.
    Anonymous,
    /// The authenticated caller (`local`/`local` when auth is off).
    Known { org_id: String, user_id: String },
}

/// The controller fields of the request context: `controller.sessionId`, `resourceId`, `threadId`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControllerContext {
    pub session_id: Option<String>,
    pub resource_id: Option<String>,
    pub thread_id: Option<String>,
}

/// Everything `resolveFactoryToolScope` takes from the request. `controller: None` is a request
/// context without a controller.
#[derive(Debug, Clone)]
pub struct ScopeInput {
    pub controller: Option<ControllerContext>,
    pub caller: Caller,
}

/// `{ sessionId, threadId }` of the session that started this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub session_id: String,
    pub thread_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    User,
    Worker,
}

/// The resolved scope. Fields the sessions processor does not read are left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub org_id: String,
    pub factory_project_id: String,
    pub user_id: String,
    pub session_id: String,
    pub thread_id: String,
    pub kind: ScopeKind,
    pub origin: Option<Origin>,
}

/// `Boolean(value)` for an optional string: absent and empty are both falsy.
fn truthy(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.is_empty())
}

fn identity_of(row: &SessionRow) -> SessionIdentity {
    SessionIdentity {
        session_id: row.session_id.clone(),
        user_id: row.user_id.clone(),
        factory_project_id: row.factory_project_id.clone(),
        branch: row.branch.clone(),
        origin_session_id: row.origin_session_id.clone(),
        visibility: row.visibility,
    }
}

/// `resolveFactoryToolScope`. `Ok(None)` is the dist's `null`.
pub fn resolve_scope<S: SessionsStore + ?Sized>(
    store: &S,
    input: &ScopeInput,
) -> Result<Option<Scope>, Thrown> {
    let Some(controller) = &input.controller else {
        return Ok(None);
    };
    let (Some(session_id), Some(resource_id), Some(thread_id)) = (
        truthy(controller.session_id.as_deref()),
        truthy(controller.resource_id.as_deref()),
        truthy(controller.thread_id.as_deref()),
    ) else {
        return Ok(None);
    };
    // The dist requires a resource id but never reads it here.
    let _ = resource_id;
    let caller = match &input.caller {
        Caller::Refused => return Ok(None),
        other => other,
    };

    let Some(row) = store.session_by_id(session_id)? else {
        return Ok(None);
    };
    let Some(project_id) = truthy(row.factory_project_id.as_deref()) else {
        return Ok(None);
    };
    if let Caller::Known { org_id, .. } = caller
        && &row.org_id != org_id
    {
        return Ok(None);
    }

    let origin = match (
        truthy(row.origin_session_id.as_deref()),
        truthy(row.origin_thread_id.as_deref()),
    ) {
        (Some(session), Some(thread)) => Some(Origin {
            session_id: session.to_owned(),
            thread_id: thread.to_owned(),
        }),
        _ => None,
    };

    // `isWorkerSession` short-circuits on the origin, so the run-binding read happens only without one.
    let run_bound = if truthy(row.origin_session_id.as_deref()).is_none() {
        match (truthy(Some(&row.org_id)), truthy(Some(project_id))) {
            (Some(org), Some(project)) => store.has_run_binding(org, project, &row.session_id)?,
            _ => false,
        }
    } else {
        false
    };
    let worker = is_worker_session(&identity_of(&row), run_bound);

    let (org_id, user_id, kind) = if worker {
        (row.org_id.clone(), row.user_id.clone(), ScopeKind::Worker)
    } else {
        let Caller::Known { org_id, user_id } = caller else {
            return Ok(None);
        };
        if matches!(row.visibility, Visibility::Private) && row.user_id != *user_id {
            return Ok(None);
        }
        (org_id.clone(), user_id.clone(), ScopeKind::User)
    };

    if !store.project_exists(&org_id, project_id)? {
        return Ok(None);
    }

    Ok(Some(Scope {
        org_id,
        factory_project_id: project_id.to_owned(),
        user_id,
        session_id: row.session_id.clone(),
        thread_id: thread_id.to_owned(),
        kind,
        origin,
    }))
}
