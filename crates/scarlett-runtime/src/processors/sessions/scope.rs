use crate::sessions::memory_resource::is_worker_session;
use crate::sessions::{SessionIdentity, Visibility};

use super::store::{SessionRow, SessionsStore};
use crate::processors::js::Thrown;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    Refused,
    Anonymous,
    Known { org_id: String, user_id: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControllerContext {
    pub session_id: Option<String>,
    pub resource_id: Option<String>,
    pub thread_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ScopeInput {
    pub controller: Option<ControllerContext>,
    pub caller: Caller,
}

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

pub fn resolve_scope<S: SessionsStore + ?Sized>(
    store: &S,
    input: &ScopeInput,
) -> Result<Option<Scope>, Thrown> {
    let Some(controller) = &input.controller else {
        return Ok(None);
    };
    let (Some(session_id), Some(resource_id), Some(thread_id)) = (
        crate::non_empty(controller.session_id.as_deref()),
        crate::non_empty(controller.resource_id.as_deref()),
        crate::non_empty(controller.thread_id.as_deref()),
    ) else {
        return Ok(None);
    };
    let _ = resource_id;
    let caller = match &input.caller {
        Caller::Refused => return Ok(None),
        other => other,
    };

    let Some(row) = store.session_by_id(session_id)? else {
        return Ok(None);
    };
    let Some(project_id) = crate::non_empty(row.factory_project_id.as_deref()) else {
        return Ok(None);
    };
    if let Caller::Known { org_id, .. } = caller
        && &row.org_id != org_id
    {
        return Ok(None);
    }

    let origin = match (
        crate::non_empty(row.origin_session_id.as_deref()),
        crate::non_empty(row.origin_thread_id.as_deref()),
    ) {
        (Some(session), Some(thread)) => Some(Origin {
            session_id: session.to_owned(),
            thread_id: thread.to_owned(),
        }),
        _ => None,
    };

    let run_bound = if crate::non_empty(row.origin_session_id.as_deref()).is_none() {
        match (
            crate::non_empty(Some(&row.org_id)),
            crate::non_empty(Some(project_id)),
        ) {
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
