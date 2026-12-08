//! Port of `session/session-threads.js`: which memory resource a session runs
//! under, which threads belong to it, and which threads move on a visibility
//! change. Run-binding lookups are I/O; callers pass their results in.

use std::collections::HashSet;

use crate::{SessionIdentity, Thread, Visibility, truthy};

/// The resource a person's session belongs on for a visibility: its Factory's
/// once org-visible, its owner's while private.
pub fn user_session_resource_for(session: &SessionIdentity, visibility: Visibility) -> String {
    match (visibility, truthy(session.factory_project_id.as_deref())) {
        (Visibility::Org, Some(factory)) => factory.to_owned(),
        _ => session.user_id.clone(),
    }
}

/// `memoryResourceOf`: the one memory resource a Factory session runs under.
///
/// `own` is the thread whose id equals the session id, `run_bound` is whether
/// the session has a run binding for its Factory.
pub fn memory_resource_of(
    session: &SessionIdentity,
    own: Option<&Thread>,
    run_bound: bool,
) -> String {
    let own_resource = own.and_then(|t| truthy(t.resource_id.as_deref()));
    let factory = truthy(session.factory_project_id.as_deref());
    let shared_candidate = truthy(session.branch.as_deref())
        .is_some_and(|b| b.starts_with("slack/"))
        || truthy(session.origin_session_id.as_deref()).is_some();
    if shared_candidate {
        let shared = match session.visibility {
            Visibility::Private => truthy(Some(session.user_id.as_str())),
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

/// A side session works for the session that started it, and any session with
/// a run binding (active or revoked) stays a worker.
pub fn is_worker_session(session: &SessionIdentity, run_bound: bool) -> bool {
    truthy(session.origin_session_id.as_deref()).is_some() || run_bound
}

/// `sessionStampCounts`: whether a `factorySessionId` stamp counts under `resource_id`.
/// A private session's stamp never counts on its Factory's resource.
pub fn session_stamp_counts(session: &SessionIdentity, resource_id: &str) -> bool {
    !(session.visibility == Visibility::Private
        && truthy(session.factory_project_id.as_deref()).is_some()
        && Some(resource_id) == session.factory_project_id.as_deref())
}

/// `sessionThreadsToMove`: own and stamped threads on the owner's or Factory's
/// resource that are not already on `resource_id`, deduplicated in order.
pub fn session_threads_to_move(
    session: &SessionIdentity,
    resource_id: &str,
    own: Option<&Thread>,
    stamped: &[Thread],
) -> Vec<String> {
    let factory = truthy(session.factory_project_id.as_deref());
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

/// `sort((a, b) => b.updatedAt - a.updatedAt)[0]`: the newest thread. A stable sort keeps
/// the first of equally recent threads, so only a strictly newer thread replaces it.
pub fn newest_thread(threads: &[Thread]) -> Option<&Thread> {
    threads
        .iter()
        .fold(None, |best: Option<&Thread>, t| match best {
            Some(b) if b.updated_at_ms >= t.updated_at_ms => Some(b),
            _ => Some(t),
        })
}

/// `listFactorySessionThreads`: the session's own and stamped threads under its
/// memory resource, then legacy threads keyed by the session id as resource.
/// Thread ids are unique in the result; a later thread with the same id
/// replaces the value but keeps the first position (JavaScript `Map` order).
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
