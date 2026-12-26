use serde_json::Value;

use crate::memory::org_seed::{SessionState, has_resolved_org, seed_session_org_best_effort};

pub const DEFAULT_OBSERVATION_THRESHOLD: u64 = 30_000;
pub const DEFAULT_REFLECTION_THRESHOLD: u64 = 40_000;

pub const SESSION_HYDRATION_WARNING: &str =
    "[Factory session hydration] Unable to resolve the session organization.";

pub trait HydrationSession: SessionState {
    fn session_id(&self) -> String;
}

pub trait OrgLookup {
    type Error;

    fn org_id_for_session(&self, session_id: &str) -> Result<Option<String>, Self::Error>;
}

pub fn hydrate_session_memory_settings<S: HydrationSession, L: OrgLookup>(
    session: &mut S,
    lookup: &L,
) -> Vec<&'static str> {
    let state = session.snapshot();
    if state
        .get("factoryProjectId")
        .and_then(crate::non_empty_str)
        .is_some()
        && has_resolved_org(state.get("factoryOrgId").and_then(Value::as_str))
    {
        return Vec::new();
    }
    let mut warnings = Vec::new();
    match lookup.org_id_for_session(&session.session_id()) {
        Ok(org_id) => {
            warnings.extend(seed_session_org_best_effort(session, org_id.as_deref()));
        }
        Err(_) => {
            warnings.push(SESSION_HYDRATION_WARNING);
            if session
                .snapshot()
                .get("factoryOrgId")
                .and_then(crate::non_empty_str)
                .is_none()
            {
                warnings.extend(seed_session_org_best_effort(session, None));
            }
        }
    }
    warnings
}
