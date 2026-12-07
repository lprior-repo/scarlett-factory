//! Port of `integrations/gitlab/reconciliation-config.js` (`gitlabReconciliationInterval`).
//!
//! The original reads `MASTRACODE_GITLAB_RECONCILE_INTERVAL_MS`, falling back to the legacy
//! `MASTRACODE_GITLAB_ISSUE_RECONCILE_INTERVAL_MS`, through `process.env`. The lookup is
//! injected so the replay can supply the captured environment.

use factory_reconcile::config::optional_positive_integer;

pub const RECONCILE_INTERVAL_VAR: &str = "MASTRACODE_GITLAB_RECONCILE_INTERVAL_MS";
pub const LEGACY_RECONCILE_INTERVAL_VAR: &str = "MASTRACODE_GITLAB_ISSUE_RECONCILE_INTERVAL_MS";

/// `configuredValue(primary, legacy)`: the primary value when it has non-blank text, otherwise
/// the legacy value. An invalid non-blank primary does not fall back.
fn configured_value<'a>(primary: Option<&'a str>, legacy: Option<&'a str>) -> Option<&'a str> {
    match primary {
        Some(value) if !value.trim().is_empty() => Some(value),
        _ => legacy,
    }
}

/// `gitlabReconciliationInterval()` with the environment supplied by `env`.
pub fn gitlab_reconciliation_interval(env: impl Fn(&str) -> Option<String>) -> Option<u64> {
    let primary = env(RECONCILE_INTERVAL_VAR);
    let legacy = env(LEGACY_RECONCILE_INTERVAL_VAR);
    optional_positive_integer(configured_value(primary.as_deref(), legacy.as_deref()))
}
