use crate::sessions::Visibility;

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

fn origin_of(row: &SessionRow) -> Option<Origin> {
    match (
        crate::non_empty(row.origin_session_id.as_deref()),
        crate::non_empty(row.origin_thread_id.as_deref()),
    ) {
        (Some(session), Some(thread)) => Some(Origin {
            session_id: session.to_owned(),
            thread_id: thread.to_owned(),
        }),
        _ => None,
    }
}

fn has_run_binding<S: SessionsStore + ?Sized>(
    store: &S,
    row: &SessionRow,
    project_id: &str,
) -> Result<bool, Thrown> {
    if crate::non_empty(row.origin_session_id.as_deref()).is_some() {
        return Ok(false);
    }
    match (
        crate::non_empty(Some(&row.org_id)),
        crate::non_empty(Some(project_id)),
    ) {
        (Some(org), Some(project)) => store.has_run_binding(org, project, &row.session_id),
        _ => Ok(false),
    }
}

fn scope_identity<'a>(
    row: &'a SessionRow,
    caller: &'a Caller,
    run_bound: bool,
) -> Option<(&'a str, &'a str, ScopeKind)> {
    let worker = crate::non_empty(row.origin_session_id.as_deref()).is_some() || run_bound;
    if worker {
        return Some((&row.org_id, &row.user_id, ScopeKind::Worker));
    }
    let Caller::Known { org_id, user_id } = caller else {
        return None;
    };
    if matches!(row.visibility, Visibility::Private) && &row.user_id != user_id {
        return None;
    }
    Some((org_id, user_id, ScopeKind::User))
}

pub fn resolve_scope<S: SessionsStore + ?Sized>(
    store: &S,
    input: &ScopeInput,
) -> Result<Option<Scope>, Thrown> {
    let Some(controller) = &input.controller else {
        return Ok(None);
    };
    let (Some(session_id), Some(_), Some(thread_id)) = (
        crate::non_empty(controller.session_id.as_deref()),
        crate::non_empty(controller.resource_id.as_deref()),
        crate::non_empty(controller.thread_id.as_deref()),
    ) else {
        return Ok(None);
    };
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
    let origin = origin_of(&row);
    let run_bound = has_run_binding(store, &row, project_id)?;
    let Some((org_id, user_id, kind)) = scope_identity(&row, caller, run_bound) else {
        return Ok(None);
    };
    if !store.project_exists(org_id, project_id)? {
        return Ok(None);
    }
    Ok(Some(Scope {
        org_id: org_id.to_owned(),
        factory_project_id: project_id.to_owned(),
        user_id: user_id.to_owned(),
        session_id: row.session_id.clone(),
        thread_id: thread_id.to_owned(),
        kind,
        origin,
    }))
}
