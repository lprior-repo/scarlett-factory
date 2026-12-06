//! Summary of Factory connection checks; callers supply already resolved statuses.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConnectionStatus {
    Connected,
    Available,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IntegrationStatus<'a> {
    pub id: &'a str,
    /// `None` means the integration does not expose a check.
    pub status: Option<ConnectionStatus>,
}

fn display_name(id: &str) -> &str {
    match id {
        "github" => "GitHub",
        "gitlab" => "GitLab",
        "incidentio" => "incident.io",
        "jira" => "Jira",
        "linear" => "Linear",
        "vanta" => "Vanta",
        other => other,
    }
}

/// Retains input order within each status group. Omits unreported integrations.
pub fn describe_integrations(integrations: &[IntegrationStatus<'_>]) -> Option<String> {
    use ConnectionStatus::{Available, Connected, Unknown};

    let mut line = String::new();
    for (status, label) in [
        (Connected, "connected"),
        (Available, "available"),
        (Unknown, "status unknown"),
    ] {
        let mut names = integrations
            .iter()
            .filter(|integration| integration.status == Some(status))
            .map(|integration| display_name(integration.id));
        let Some(first) = names.next() else { continue };
        if line.is_empty() {
            line.push_str("Intake: ");
            if status == Available
                && !integrations
                    .iter()
                    .any(|integration| integration.status == Some(Unknown))
            {
                line.push_str("none connected · ");
            }
        } else {
            line.push_str(" · ");
        }
        line.push_str(first);
        for name in names {
            line.push_str(", ");
            line.push_str(name);
        }
        line.push(' ');
        line.push_str(label);
    }
    (!line.is_empty()).then_some(line)
}

#[cfg(test)]
mod tests {
    use super::{ConnectionStatus as Status, IntegrationStatus, describe_integrations};
    use serde_json::{Value, json};

    #[test]
    fn summarizes_connection_states_like_patched_factory() -> Result<(), Box<dyn std::error::Error>>
    {
        use Status::{Available, Connected, Unknown};

        let item = |id, status| IntegrationStatus { id, status };
        let mixed = [
            item("github", Some(Connected)),
            item("jira", Some(Available)),
            item("linear", Some(Unknown)),
            item("custom", Some(Connected)),
            item("gitlab", Some(Available)),
        ];
        let available = [
            item("github", Some(Available)),
            item("custom-source", Some(Available)),
        ];
        let uncertainty = [
            item("vanta", Some(Available)),
            item("incidentio", Some(Unknown)),
        ];
        let skipped = [item("custom-a", None), item("custom-b", None)];
        let cases: [(&str, &[IntegrationStatus<'_>]); 5] = [
            ("zero", &[]),
            ("all-skipped", &skipped),
            ("mixed", &mixed),
            ("only-available", &available),
            ("available-unknown", &uncertainty),
        ];
        let recorded = include_str!("../parity/integration_startup_summary.jsonl");
        assert_eq!(recorded.lines().count(), cases.len());
        for (line, (name, statuses)) in recorded.lines().zip(cases) {
            let expected: Value = serde_json::from_str(line)?;
            assert_eq!(json!(name), expected["name"]);
            assert_eq!(
                json!(describe_integrations(statuses)),
                expected["output"],
                "{name}"
            );
        }
        Ok(())
    }
}
