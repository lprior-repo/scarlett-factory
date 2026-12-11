#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    Absent,
    Resolved(bool),
    Rejected,
}

pub fn display_name(id: &str) -> &str {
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

pub fn describe_integrations(integrations: &[(&str, Probe)]) -> Option<String> {
    let mut connected = Vec::new();
    let mut available = Vec::new();
    let mut unknown = Vec::new();
    for (id, probe) in integrations {
        let bucket = match probe {
            Probe::Absent => continue,
            Probe::Resolved(true) => &mut connected,
            Probe::Resolved(false) => &mut available,
            Probe::Rejected => &mut unknown,
        };
        bucket.push(display_name(id));
    }

    let mut parts: Vec<String> = Vec::new();
    if connected.is_empty() && unknown.is_empty() && !available.is_empty() {
        parts.push("none connected".to_owned());
    }
    let groups = [
        (connected, "connected"),
        (available, "available"),
        (unknown, "status unknown"),
    ];
    let mut group_parts = Vec::new();
    for (names, status) in groups {
        if !names.is_empty() {
            group_parts.push(format!("{} {status}", names.join(", ")));
        }
    }
    if group_parts.is_empty() {
        return None;
    }
    parts.extend(group_parts);
    Some(format!("Intake: {}", parts.join(" \u{00B7} ")))
}
