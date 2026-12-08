//! `startup-summary.js`: the one-line "which integrations are connected" intake summary.
//!
//! The JavaScript fans out `hasActiveConnections()` across every integration with `Promise.all`
//! and then groups the results. The async fan-out belongs to the caller; this module takes the
//! already-resolved probe outcomes, in integration order.

/// Outcome of one integration's `hasActiveConnections` probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// The integration does not implement `hasActiveConnections`; it is skipped.
    Absent,
    /// The probe resolved with a connection flag.
    Resolved(bool),
    /// The probe rejected; the integration is listed as `status unknown`.
    Rejected,
}

/// Display name for a provider id; unknown ids are shown verbatim.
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

/// `describeIntegrations`: `None` when no integration reports a status.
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
