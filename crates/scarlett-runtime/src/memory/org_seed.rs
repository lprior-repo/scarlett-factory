use serde_json::{Map, Value};

use crate::memory::js::trim;

pub trait SessionState {
    type Error;

    fn snapshot(&self) -> Map<String, Value>;

    fn set(&mut self, updates: Map<String, Value>) -> Result<(), Self::Error>;
}

pub fn read_request_context_org_id(user: Option<&Value>) -> Option<&str> {
    match user {
        Some(Value::Object(map)) => map.get("organizationId").and_then(Value::as_str),
        _ => None,
    }
}

pub fn has_resolved_org(org_id: Option<&str>) -> bool {
    org_id.is_some_and(|org| !trim(org).is_empty())
}

pub fn seed_session_org<S: SessionState>(
    session: &mut S,
    org_id: Option<&str>,
) -> Result<(), S::Error> {
    let resolved = match org_id.map(trim) {
        Some(value) => value,
        None => "",
    };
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
        if state.get("factoryOrgUnresolved").and_then(Value::as_bool) == Some(true) {
            updates.insert("factoryOrgUnresolved".to_owned(), Value::Bool(false));
        }
    }
    if updates.is_empty() {
        return Ok(());
    }
    session.set(updates)
}

pub const ORG_SEED_WARNING: &str = "[Factory org seed] Unable to record the session organization.";

pub fn seed_session_org_best_effort<S: SessionState>(
    session: &mut S,
    org_id: Option<&str>,
) -> Option<&'static str> {
    seed_session_org(session, org_id)
        .err()
        .map(|_| ORG_SEED_WARNING)
}
