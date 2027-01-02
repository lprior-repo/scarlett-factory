use dioxus::prelude::*;
use scarlett_core::benchmark::{Arm, Comparison, Report};
use super::super::http::HttpApi;

#[component]
pub(super) fn Benchmarks(project_id: String) -> Element {
    let mut reports = use_resource(use_reactive!(|project_id| {
        async move { HttpApi::new("").benchmarks(&project_id).await }
    }));
    rsx! {
        section { class: "metrics-dashboard", aria_label: "Factory benchmarks",
            h2 { "Factory benchmarks" }
            p { "Latest ten frozen trials. Elapsed time includes queueing, retries and settlement." }
            button { r#type: "button", onclick: move |_| reports.restart(), "Refresh benchmarks" }
            match &*reports.read() {
                None => rsx! { p { role: "status", "Loading benchmarks…" } },
                Some(Err(error)) => rsx! { p { role: "alert", "Could not load benchmarks: {error.message}" } },
                Some(Ok(page)) if page.benchmarks.is_empty() => rsx! { p { "No captured trials for this project." } },
                Some(Ok(page)) => rsx! {
                    for report in &page.benchmarks {
                        article { key: "{report.trial_id}", class: "metric-card", {trial(report)} }
                    }
                },
            }
        }
    }
}

fn rate(value: Option<f64>) -> String {
    value.map_or_else(|| "Indeterminate".into(), |n| format!("{n:.3}"))
}

fn optional(value: Option<u32>) -> String {
    value.map_or_else(|| "Unknown".into(), |n| n.to_string())
}

fn money(value: Option<u64>) -> String {
    value.map_or_else(|| "Unresolved".into(), |n| format!("${}.{:06}", n / 1_000_000, n % 1_000_000))
}

fn summary(comparison: &Comparison) -> String {
    match comparison {
        Comparison::Indeterminate { reason } => format!("Indeterminate — {reason}"),
        Comparison::Measured { productivity_ratio, speedup: Some(speed), quality_preserved: true } =>
            format!("{productivity_ratio:.3}× outcomes per dollar · {speed:.3}× measured speed"),
        Comparison::Measured { productivity_ratio, .. } =>
            format!("{productivity_ratio:.3}× outcomes per dollar · speed withheld: quality not established"),
    }
}

fn trial(report: &Report) -> Element {
    rsx! {
        h3 { "{report.trial_id} · {report.mode}" }
        p { "{report.start} – {report.end}" }
        p { for (kind, count) in &report.mix { span { key: "{kind:?}", "{kind:?}: {count}  " } } }
        p { strong { "Versus independent agent: " } {summary(&report.versus_conventional)} }
        p { strong { "Versus current release: " } {summary(&report.versus_release)} }
        div { class: "metrics-grid",
            {arm("Independent agent", &report.conventional)}
            {arm("Current Scarlett", &report.release)}
            {arm("Candidate", &report.candidate)}
        }
        if let Some(research) = &report.research {
            details {
                summary { "Research {research.order} · {research.workload} · {research.disposition}" }
                p { "Constraint: {research.constraint} · {research.rationale}" }
                dl { for (key, state) in &research.evidence { div { key: "{key}", dt { "{key}" } dd { "{state}" } } } }
            }
        }
    }
}

fn arm(name: &str, value: &Arm) -> Element {
    let audit = &value.audit;
    let env = &value.environment;
    let accepted = value.accepted.len();
    rsx! {
        section { class: "metric-card",
            h4 { "{name} · {env.version}" }
            p { strong { {rate(value.outcomes_per_dollar)} } " accepted weight / dollar" }
            p { strong { "{value.integrations_per_hour:.3}" } " verified integrations / hour" }
            p { "{accepted} accepted · weight {value.weight} · {value.unresolved} unresolved · {value.elapsed_hours:.3} hours" }
            p { "Escaped defects: " {optional(audit.escaped_defects)} " · Rollbacks: " {optional(audit.rollbacks)} }
            p { "Compute: " {money(value.compute_microusd)} " · {value.unresolved_costs} unresolved costs" }
            details {
                summary { "Outcomes and accounting" }
                ul { for outcome in &value.accepted { li { key: "{outcome}", "{outcome}" } } }
                p { "Provider charges on settled outcomes: " {money(Some(value.settled_provider_microusd))} }
                p { "Additional local compute: " {money(audit.local_compute_microusd)} }
                p { "{value.manual} manual · {value.autonomous} autonomous · {value.unknown_origin} unknown origin" }
                p { "Human intervention (minutes): " {optional(audit.intervention_minutes)} }
                p { "Tools: {env.tools} · Hardware: {env.hardware} · Energy: {env.energy_accounting}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_cost_is_not_zero_and_quality_loss_cannot_display_speedup() {
        assert_eq!(rate(None), "Indeterminate");
        assert_eq!(money(Some(1_000_001)), "$1.000001");
        let output = summary(&Comparison::Measured { productivity_ratio: 2.0, speedup: Some(7.0), quality_preserved: false });
        assert!(output.contains("speed withheld"));
        assert!(!output.contains("7.000"));
    }
}
