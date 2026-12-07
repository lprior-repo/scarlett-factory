//! Port of `session/memory-settings-hydration.js` and the org-seeding half of
//! `session/org-seed.js` (`hasResolvedOrg`, `seedSessionOrg`).
//!
//! Memory settings stay database-authoritative and are never copied into
//! session state. The JavaScript `console.warn` calls are returned as
//! `HydrationReport::warnings` so the caller decides where they go.

use serde_json::Value;

use crate::FactoryError;
use crate::model_packs::js_is_space;
use crate::ports::{HydrationReport, SessionState, SourceControl, is_truthy};

/// Default thresholds mirror the TUI `/om` fallbacks.
pub const DEFAULT_OBSERVATION_THRESHOLD: u64 = 30_000;
pub const DEFAULT_REFLECTION_THRESHOLD: u64 = 40_000;

/// `hasResolvedOrg`: a string that is non-empty after JavaScript trimming.
pub fn has_resolved_org(org_id: Option<&Value>) -> bool {
    matches!(org_id, Some(Value::String(text)) if !text.trim_matches(js_is_space).is_empty())
}

/// `seedSessionOrg`: records the trimmed org, or marks the session unresolved
/// when there is none. A successful resolve clears a stale unresolved marker.
/// Best-effort: a failed write is returned for the caller to report.
pub fn seed_session_org(
    session: &mut dyn SessionState,
    org_id: Option<&str>,
) -> Option<FactoryError> {
    let resolved = org_id.unwrap_or("").trim_matches(js_is_space);
    let values = session.values();
    let mut updates = Vec::new();
    if resolved.is_empty() {
        if values.get("factoryOrgUnresolved") != Some(&Value::Bool(true)) {
            updates.push(("factoryOrgUnresolved", Some(Value::Bool(true))));
        }
    } else {
        if values.get("factoryOrgId") != Some(&Value::String(resolved.to_owned())) {
            updates.push(("factoryOrgId", Some(Value::String(resolved.to_owned()))));
        }
        if is_truthy(values.get("factoryOrgUnresolved")) {
            updates.push(("factoryOrgUnresolved", Some(Value::Bool(false))));
        }
    }
    if updates.is_empty() {
        return None;
    }
    session.set(updates).err()
}

/// `hydrateSessionMemorySettings`: seeds a freshly created session's org from
/// its source-control row. A session that already has a project and a resolved
/// org is left alone. A failed lookup is reported, and the session is marked
/// unresolved only when it has no org of its own yet.
pub fn hydrate_session_memory_settings(
    session_id: &str,
    session: &mut dyn SessionState,
    source_control: &dyn SourceControl,
) -> HydrationReport {
    let mut report = HydrationReport::default();
    let values = session.values();
    if is_truthy(values.get("factoryProjectId")) && has_resolved_org(values.get("factoryOrgId")) {
        return report;
    }
    match source_control.get_by_session_id(session_id) {
        Ok(record) => {
            let org_id = record.and_then(|row| row.org_id);
            report
                .warnings
                .extend(seed_session_org(session, org_id.as_deref()));
        }
        Err(error) => {
            report.warnings.push(error);
            if !is_truthy(session.values().get("factoryOrgId")) {
                report.warnings.extend(seed_session_org(session, None));
            }
        }
    }
    report
}
