//! Port of `@mastra/factory` `session/memory-settings-hydration.js`: seeding a freshly created
//! session's tenant org from its source-control row. Memory thresholds stay DB-authoritative and are
//! not copied into session state.
use serde_json::Value;

use crate::js::truthy;
use crate::org_seed::{SessionState, has_resolved_org, seed_session_org_best_effort};

/// Default thresholds mirror the TUI `/om` fallbacks.
pub const DEFAULT_OBSERVATION_THRESHOLD: u64 = 30_000;
pub const DEFAULT_REFLECTION_THRESHOLD: u64 = 40_000;

/// The warning logged when the source-control lookup fails.
pub const SESSION_HYDRATION_WARNING: &str =
    "[Factory session hydration] Unable to resolve the session organization.";

/// A session that can be hydrated: its state, plus the identity the source-control row is keyed by.
pub trait HydrationSession: SessionState {
    fn session_id(&self) -> String;
}

/// `sourceControl.sessions.getBySessionId(...)`, reduced to the one field hydration reads. A missing
/// row is `Ok(None)`; a non-string `orgId` is the adapter's to map to `None`.
pub trait OrgLookup {
    type Error;

    fn org_id_for_session(&self, session_id: &str) -> Result<Option<String>, Self::Error>;
}

/// `hydrateSessionMemorySettings`: returns the warnings the original logs. A session that already has
/// a project and a resolved org is left alone and never looked up.
pub fn hydrate_session_memory_settings<S: HydrationSession, L: OrgLookup>(
    session: &mut S,
    lookup: &L,
) -> Vec<&'static str> {
    let state = session.snapshot();
    if truthy(state.get("factoryProjectId"))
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
            if !truthy(session.snapshot().get("factoryOrgId")) {
                warnings.extend(seed_session_org_best_effort(session, None));
            }
        }
    }
    warnings
}
