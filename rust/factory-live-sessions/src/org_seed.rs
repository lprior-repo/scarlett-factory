//! Port of `session/org-seed.js`: reading the tenant organization off a request context
//! and recording it on a session, or marking it unresolved.

use serde_json::Value;

/// Read the tenant org off a request context's `user` value. Only a string
/// `organizationId` of an object counts; the value is returned untrimmed.
pub fn read_request_context_org_id(user: Option<&Value>) -> Option<String> {
    match user? {
        Value::Object(map) => map.get("organizationId")?.as_str().map(str::to_owned),
        _ => None,
    }
}

/// Whether an org counts as resolved: a string that is not blank after JS trimming.
pub fn has_resolved_org(org_id: Option<&str>) -> bool {
    org_id.is_some_and(|org| !mastra_workspace::environment::js_trim(org).is_empty())
}

/// The org-related session state a seed reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgState {
    pub factory_org_id: Option<String>,
    pub factory_org_unresolved: Option<bool>,
}

/// The keys a seed writes. `None` leaves a key untouched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgUpdates {
    pub factory_org_id: Option<String>,
    pub factory_org_unresolved: Option<bool>,
}

/// Plan the write for seeding `org_id`, or `None` when the state already agrees.
///
/// A blank org marks the session unresolved. A resolved org (trimmed) is recorded and
/// clears a stale unresolved marker.
pub fn plan_org_seed(state: &OrgState, org_id: Option<&str>) -> Option<OrgUpdates> {
    let resolved = org_id
        .map(mastra_workspace::environment::js_trim)
        .unwrap_or_default();
    if resolved.is_empty() {
        return (state.factory_org_unresolved != Some(true)).then_some(OrgUpdates {
            factory_org_id: None,
            factory_org_unresolved: Some(true),
        });
    }
    let id_changed = state.factory_org_id.as_deref() != Some(resolved);
    let clears_marker = state.factory_org_unresolved == Some(true);
    (id_changed || clears_marker).then(|| OrgUpdates {
        factory_org_id: id_changed.then(|| resolved.to_owned()),
        factory_org_unresolved: clears_marker.then_some(false),
    })
}

/// A session's org-state store. Writes go through the session's own state setter.
pub trait SessionOrgStore {
    type Error: std::error::Error;

    fn read_org_state(&self) -> Result<OrgState, Self::Error>;
    fn write_org_state(&mut self, updates: &OrgUpdates) -> Result<(), Self::Error>;
}

/// Seed `org_id` onto the session. Writes nothing when the state already agrees.
/// Errors are returned to the caller, which owns the best-effort policy.
pub fn seed_session_org<S: SessionOrgStore>(
    session: &mut S,
    org_id: Option<&str>,
) -> Result<(), S::Error> {
    let state = session.read_org_state()?;
    match plan_org_seed(&state, org_id) {
        Some(updates) => session.write_org_state(&updates),
        None => Ok(()),
    }
}
