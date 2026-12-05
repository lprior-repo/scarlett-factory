//! Interval value selection for Linear and incident.io, excluding warning and scheduling I/O.

use crate::gitlab_reconciliation_interval::optional_positive_integer;

/// Linear uses the shared positive interval if its issue-specific setting is missing or invalid.
pub fn linear_issue_reconciliation_interval(
    issue_specific: Option<&str>,
    shared: Option<&str>,
) -> Option<u64> {
    optional_positive_integer(issue_specific).or_else(|| optional_positive_integer(shared))
}

/// incident.io has no provider-level fallback.
pub fn incidentio_reconciliation_interval(value: Option<&str>) -> Option<u64> {
    optional_positive_integer(value)
}

#[cfg(test)]
mod tests {
    use super::{incidentio_reconciliation_interval, linear_issue_reconciliation_interval};
    use crate::gitlab_reconciliation_interval::optional_positive_integer;
    use serde_json::{Value, json};

    #[test]
    fn reproduces_pinned_linear_and_incidentio_intervals() -> Result<(), serde_json::Error> {
        for line in include_str!("../parity/integration_reconciliation_interval.jsonl").lines() {
            let case: Value = serde_json::from_str(line)?;
            let name = &case["name"];
            if let Some(parser) = case["parser"].as_str() {
                assert_eq!(
                    json!(optional_positive_integer(Some(parser))),
                    case["parsed"],
                    "{name}"
                );
                continue;
            }
            let env = &case["env"];
            let linear = linear_issue_reconciliation_interval(
                env["MASTRACODE_LINEAR_ISSUE_RECONCILE_INTERVAL_MS"].as_str(),
                env["MASTRACODE_LINEAR_RECONCILE_INTERVAL_MS"].as_str(),
            );
            let incidentio = incidentio_reconciliation_interval(
                env["MASTRACODE_INCIDENT_IO_RECONCILE_INTERVAL_MS"].as_str(),
            );
            assert_eq!(json!(linear), case["linear"], "{name}");
            assert_eq!(json!(incidentio), case["incidentio"], "{name}");
        }
        Ok(())
    }
}
