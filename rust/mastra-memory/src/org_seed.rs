//! Port of `@mastra/factory` `session/org-seed.js`: recording a session's tenant organization in its
//! state, and reading the organization off a request context's `user`.
use serde_json::{Map, Value};

use crate::js::{trim, truthy};

/// The state surface `seedSessionOrg` needs: a snapshot of the current state object and a partial
/// update (`state.set`), which may fail.
pub trait SessionState {
    type Error;

    fn snapshot(&self) -> Map<String, Value>;

    fn set(&mut self, updates: Map<String, Value>) -> Result<(), Self::Error>;
}

/// `readRequestContextOrgId`: the `organizationId` string on a request context's `user` object.
pub fn read_request_context_org_id(user: Option<&Value>) -> Option<&str> {
    match user {
        Some(Value::Object(map)) => map.get("organizationId").and_then(Value::as_str),
        _ => None,
    }
}

/// `hasResolvedOrg`: a string whose JavaScript-trimmed form is non-empty.
pub fn has_resolved_org(org_id: Option<&str>) -> bool {
    org_id.is_some_and(|org| !trim(org).is_empty())
}

/// `seedSessionOrg`: records the trimmed org on the session, or marks it unresolved when there is
/// none, and clears a stale marker after a successful resolve. Writes only the changed keys. A failed
/// write is returned; the caller decides whether to log and continue (the original is best-effort).
pub fn seed_session_org<S: SessionState>(
    session: &mut S,
    org_id: Option<&str>,
) -> Result<(), S::Error> {
    let resolved = org_id.map(trim).unwrap_or("");
    let state = session.snapshot();
    let mut updates = Map::new();
    if resolved.is_empty() {
        if state.get("factoryOrgUnresolved") != Some(&Value::Bool(true)) {
            updates.insert("factoryOrgUnresolved".to_owned(), Value::Bool(true));
        }
    } else {
        if state.get("factoryOrgId").and_then(Value::as_str) != Some(resolved) {
            updates.insert(
                "factoryOrgId".to_owned(),
                Value::String(resolved.to_owned()),
            );
        }
        if truthy(state.get("factoryOrgUnresolved")) {
            updates.insert("factoryOrgUnresolved".to_owned(), Value::Bool(false));
        }
    }
    if updates.is_empty() {
        return Ok(());
    }
    session.set(updates)
}

/// The warning `seedSessionOrg` logs when the state write fails.
pub const ORG_SEED_WARNING: &str = "[Factory org seed] Unable to record the session organization.";

/// Best-effort `seedSessionOrg`: a failed write becomes the warning the original logs, and the
/// session continues. Returns that warning, if any.
pub fn seed_session_org_best_effort<S: SessionState>(
    session: &mut S,
    org_id: Option<&str>,
) -> Option<&'static str> {
    seed_session_org(session, org_id)
        .err()
        .map(|_| ORG_SEED_WARNING)
}
