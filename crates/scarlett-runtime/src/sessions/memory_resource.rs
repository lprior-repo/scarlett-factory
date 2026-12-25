use std::collections::HashSet;

use crate::sessions::{SessionIdentity, Thread, Visibility};

pub fn user_session_resource_for(session: &SessionIdentity, visibility: Visibility) -> String {
    match (
        visibility,
        crate::non_empty(session.factory_project_id.as_deref()),
    ) {
        (Visibility::Org, Some(factory)) => factory.to_owned(),
        _ => session.user_id.clone(),
    }
}

pub fn memory_resource_of(
    session: &SessionIdentity,
    own: Option<&Thread>,
    run_bound: bool,
) -> String {
    let own_resource = own.and_then(|t| crate::non_empty(t.resource_id.as_deref()));
    let factory = crate::non_empty(session.factory_project_id.as_deref());
    let shared_candidate = crate::non_empty(session.branch.as_deref())
        .is_some_and(|b| b.starts_with("slack/"))
        || crate::non_empty(session.origin_session_id.as_deref()).is_some();
    if shared_candidate {
        let shared = match session.visibility {
            Visibility::Private => crate::non_empty(Some(session.user_id.as_str())),
            Visibility::Org => factory,
        };
        if let Some(shared) = shared {
            return match own_resource {
                Some(r) if r == session.session_id || r == shared => r.to_owned(),
                _ => shared.to_owned(),
            };
        }
    }
    let mut allowed: Vec<&str> = vec![session.session_id.as_str(), session.user_id.as_str()];
    if (run_bound || session.visibility == Visibility::Org)
        && let Some(factory) = factory
    {
        allowed.push(factory);
    }
    if let Some(r) = own_resource
        && allowed.contains(&r)
    {
        return r.to_owned();
    }
    user_session_resource_for(session, session.visibility)
}

pub fn is_worker_session(session: &SessionIdentity, run_bound: bool) -> bool {
    crate::non_empty(session.origin_session_id.as_deref()).is_some() || run_bound
}

pub fn session_stamp_counts(session: &SessionIdentity, resource_id: &str) -> bool {
    !(session.visibility == Visibility::Private
        && crate::non_empty(session.factory_project_id.as_deref()).is_some()
        && Some(resource_id) == session.factory_project_id.as_deref())
}

pub fn session_threads_to_move(
    session: &SessionIdentity,
    resource_id: &str,
    own: Option<&Thread>,
    stamped: &[Thread],
) -> Vec<String> {
    let factory = crate::non_empty(session.factory_project_id.as_deref());
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for thread in own.into_iter().chain(stamped.iter()) {
        let Some(r) = thread.resource_id.as_deref() else {
            continue;
        };
        let movable = r == session.user_id || Some(r) == factory;
        if movable && r != resource_id && seen.insert(thread.id.as_str()) {
            out.push(thread.id.clone());
        }
    }
    out
}

pub fn newest_thread(threads: &[Thread]) -> Option<&Thread> {
    threads
        .iter()
        .fold(None, |best: Option<&Thread>, t| match best {
            Some(b) if b.updated_at_ms >= t.updated_at_ms => Some(b),
            _ => Some(t),
        })
}

pub fn list_factory_session_threads(
    session: &SessionIdentity,
    own: Option<&Thread>,
    run_bound: bool,
    stamped: &[Thread],
    legacy: &[Thread],
) -> Vec<Thread> {
    let resource_id = memory_resource_of(session, own, run_bound);
    let mut owned: Vec<&Thread> = Vec::new();
    if let Some(own) = own
        && own.resource_id.as_deref() == Some(resource_id.as_str())
    {
        owned.push(own);
    }
    if session_stamp_counts(session, &resource_id) {
        owned.extend(
            stamped
                .iter()
                .filter(|t| t.resource_id.as_deref() == Some(resource_id.as_str())),
        );
    }
    let mut out: Vec<Thread> = Vec::new();
    let mut index: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for thread in owned.into_iter().chain(legacy.iter()) {
        match index.get(thread.id.as_str()) {
            Some(&i) => out[i] = thread.clone(),
            None => {
                index.insert(thread.id.as_str(), out.len());
                out.push(thread.clone());
            }
        }
    }
    out
}
