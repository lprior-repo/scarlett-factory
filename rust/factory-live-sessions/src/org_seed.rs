use serde_json::Value;

pub fn read_request_context_org_id(user: Option<&Value>) -> Option<String> {
    match user? {
        Value::Object(map) => map.get("organizationId")?.as_str().map(str::to_owned),
        _ => None,
    }
}

pub fn has_resolved_org(org_id: Option<&str>) -> bool {
    org_id.is_some_and(|org| !mastra_workspace::environment::js_trim(org).is_empty())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgState {
    pub factory_org_id: Option<String>,
    pub factory_org_unresolved: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgUpdates {
    pub factory_org_id: Option<String>,
    pub factory_org_unresolved: Option<bool>,
}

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

pub trait SessionOrgStore {
    type Error: std::error::Error;

    fn read_org_state(&self) -> Result<OrgState, Self::Error>;
    fn write_org_state(&mut self, updates: &OrgUpdates) -> Result<(), Self::Error>;
}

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
