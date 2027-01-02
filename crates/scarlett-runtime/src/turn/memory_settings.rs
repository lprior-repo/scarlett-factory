use serde_json::Value;

use crate::turn::FactoryError;
use crate::turn::model_packs::js_is_space;
use crate::turn::ports::{HydrationReport, SessionState, SourceControl};

pub const DEFAULT_OBSERVATION_THRESHOLD: u64 = 30_000;
pub const DEFAULT_REFLECTION_THRESHOLD: u64 = 40_000;

pub fn has_resolved_org(org_id: Option<&Value>) -> bool {
    matches!(org_id, Some(Value::String(text)) if !text.trim_matches(js_is_space).is_empty())
}

pub fn seed_session_org(
    session: &mut dyn SessionState,
    org_id: Option<&str>,
) -> Option<FactoryError> {
    let org_id = match org_id {
        Some(org_id) => org_id,
        None => "",
    };
    let resolved = org_id.trim_matches(js_is_space);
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
        if values.get("factoryOrgUnresolved").and_then(Value::as_bool) == Some(true) {
            updates.push(("factoryOrgUnresolved", Some(Value::Bool(false))));
        }
    }
    if updates.is_empty() {
        return None;
    }
    session.set(updates).err()
}

pub fn hydrate_session_memory_settings(
    session_id: &str,
    session: &mut dyn SessionState,
    source_control: &dyn SourceControl,
) -> HydrationReport {
    let mut report = HydrationReport::default();
    let values = session.values();
    if values
        .get("factoryProjectId")
        .and_then(crate::non_empty_str)
        .is_some()
        && has_resolved_org(values.get("factoryOrgId"))
    {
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
            if session
                .values()
                .get("factoryOrgId")
                .and_then(crate::non_empty_str)
                .is_none()
            {
                report.warnings.extend(seed_session_org(session, None));
            }
        }
    }
    report
}
