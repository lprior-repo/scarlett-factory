//! Port of the pure label and record helpers in `dist/metrics/sandbox.js`.

use crate::metrics::{FactoryMetrics, labels};

const GROUP: &str = "sandbox";

/// Maps a `timedPhase` name to the `phase` label. Only `workspace.*` phases count; the
/// `(…)` argument names a repository or outcome and is never sent.
pub fn workspace_phase_label(phase: &str) -> Option<&'static str> {
    let rest = phase.strip_prefix("workspace.")?;
    let name_len = rest
        .find(|c: char| !(c.is_ascii_alphabetic() || c == '-'))
        .unwrap_or(rest.len());
    if name_len == 0 {
        return None;
    }
    let name = &rest[..name_len];
    let tail = &rest[name_len..];
    if !tail.is_empty() {
        let inner = tail.strip_prefix('(')?.strip_suffix(')')?;
        if inner.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
            return None;
        }
    }
    match name {
        "materialize" => Some("materialize"),
        "checkout" => Some("checkout"),
        "setup" => Some("setup"),
        "setup-marker" => Some("setup_marker"),
        "sync" => Some("sync"),
        "onStart" => Some("on_start"),
        _ => None,
    }
}

/// Maps a sandbox command `phase` (e.g. `repository clone`) to the `step` label.
pub fn command_step_label(phase: &str) -> &'static str {
    if phase == "repository clone" {
        return "clone";
    }
    match phase {
        "setup" => return "setup",
        "teardown" => return "teardown",
        _ => {}
    }
    if phase.ends_with(" probe") {
        return "probe";
    }
    if phase.ends_with(" fetch") || phase.ends_with(" refresh") {
        return "fetch";
    }
    if phase.ends_with("checkout") || phase.ends_with("create") || phase.ends_with("retry") {
        return "checkout";
    }
    "other"
}

/// Records one workspace phase duration; `ok` selects the outcome label.
pub fn record_workspace_phase(metrics: &mut FactoryMetrics, phase: &str, ms: f64, ok: bool) {
    if !metrics.enabled(GROUP) {
        return;
    }
    let Some(label) = workspace_phase_label(phase) else {
        return;
    };
    metrics.observe(
        GROUP,
        "mastra_factory_sandbox_phase_ms",
        ms,
        &labels(&[
            ("phase", label),
            ("outcome", if ok { "ok" } else { "error" }),
        ]),
    );
}

/// Records one attempt of a sandbox command run during workspace setup.
pub fn record_sandbox_command(metrics: &mut FactoryMetrics, phase: &str, ms: f64, outcome: &str) {
    metrics.observe(
        GROUP,
        "mastra_factory_sandbox_command_ms",
        ms,
        &labels(&[("step", command_step_label(phase)), ("outcome", outcome)]),
    );
}
