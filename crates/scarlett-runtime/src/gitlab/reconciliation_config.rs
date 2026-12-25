use scarlett_core::reconcile::config::{js_trim, optional_positive_integer};

pub const RECONCILE_INTERVAL_VAR: &str = "SCARLETTCODE_GITLAB_RECONCILE_INTERVAL_MS";
pub const OLDER_RECONCILE_INTERVAL_VAR: &str = "SCARLETTCODE_GITLAB_ISSUE_RECONCILE_INTERVAL_MS";

fn configured_value<'a>(primary: Option<&'a str>, older_data: Option<&'a str>) -> Option<&'a str> {
    match primary {
        Some(value) if !js_trim(value).is_empty() => Some(value),
        _ => older_data,
    }
}

pub fn gitlab_reconciliation_interval(env: impl Fn(&str) -> Option<String>) -> Option<u64> {
    let primary = env(RECONCILE_INTERVAL_VAR);
    let older_data = env(OLDER_RECONCILE_INTERVAL_VAR);
    optional_positive_integer(configured_value(primary.as_deref(), older_data.as_deref()))
}
