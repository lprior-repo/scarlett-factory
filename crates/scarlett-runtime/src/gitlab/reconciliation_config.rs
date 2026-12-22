use scarlett_core::reconcile::config::{js_trim, optional_positive_integer};

pub const RECONCILE_INTERVAL_VAR: &str = "SCARLETTCODE_GITLAB_RECONCILE_INTERVAL_MS";
pub const LEGACY_RECONCILE_INTERVAL_VAR: &str = "SCARLETTCODE_GITLAB_ISSUE_RECONCILE_INTERVAL_MS";

fn configured_value<'a>(primary: Option<&'a str>, legacy: Option<&'a str>) -> Option<&'a str> {
    match primary {
        Some(value) if !js_trim(value).is_empty() => Some(value),
        _ => legacy,
    }
}

pub fn gitlab_reconciliation_interval(env: impl Fn(&str) -> Option<String>) -> Option<u64> {
    let primary = env(RECONCILE_INTERVAL_VAR);
    let legacy = env(LEGACY_RECONCILE_INTERVAL_VAR);
    optional_positive_integer(configured_value(primary.as_deref(), legacy.as_deref()))
}
