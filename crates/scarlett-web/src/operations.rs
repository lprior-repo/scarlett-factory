use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;

use crate::{ErrorNotice, Route, api, api::ApiError, feed, settings::verification};
use scarlett_core::operations::QueueCounts;

const CONTROLLER: &str = "code";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActiveRuns {
    runs: Vec<ActiveRun>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActiveRun {
    run_id: String,
    resource_id: Option<String>,
    thread_id: String,
}

async fn load_runs() -> Result<ActiveRuns, ApiError> {
    api::get(&format!("/api/agent-controller/{CONTROLLER}/active-runs")).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttentionPage {
    kinds: BTreeMap<String, AttentionCounts>,
}

#[derive(Deserialize)]
struct AttentionCounts {
    open: u64,
    unread: u64,
}

async fn load_failures(project: &str) -> Result<(u64, u64), ApiError> {
    let response: AttentionPage = api::get(&format!(
        "{}/attention?view=open&kind=automation-failed",
        api::project_path(project)
    ))
    .await?;
    let counts = response.kinds.get("automation-failed");
    Ok(counts.map_or((0, 0), |counts| (counts.open, counts.unread)))
}

#[derive(Deserialize)]
struct UsageResponse {
    rows: Vec<UsageRow>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
struct UsageRow {
    dimensions: UsageDimensions,
    measures: UsageMeasures,
    #[serde(default)]
    cost: Option<CostEvidence>,
}

#[derive(Deserialize)]
struct UsageDimensions {
    provider: Option<String>,
    model: Option<String>,
}

#[derive(Deserialize)]
struct UsageMeasures {
    #[serde(rename = "count")]
    calls: Option<f64>,
    #[serde(rename = "tokens.input.sum")]
    input_tokens: Option<f64>,
    #[serde(rename = "tokens.output.sum")]
    output_tokens: Option<f64>,
    #[serde(rename = "cost.sum")]
    cost: Option<f64>,
    #[serde(rename = "errorCount")]
    errors: Option<f64>,
}

#[derive(Deserialize)]
struct CostEvidence {
    coverage: Option<f64>,
    unit: Option<String>,
}

async fn load_model_usage(from: String, to: String) -> Result<UsageResponse, ApiError> {
    api::post(
        "/api/observability/spans/aggregate",
        &json!({
            "timeRange": {"from": from, "to": to},
            "groupBy": ["provider", "model"],
            "measures": ["count", "tokens.input.sum", "tokens.output.sum", "cost.sum", "errorCount"],
            "orderBy": {"field": "cost.sum", "direction": "desc"},
            "limit": 100
        }),
    )
    .await
}

#[component]
pub(super) fn OperationsPanel(project_id: String, range: super::overview::Range) -> Element {
    let feed::ProjectFeed {
        connected,
        mut revision,
        ..
    } = use_context();
    let mut refresh = use_signal(|| 0_u64);
    let failures = use_resource({
        let project_id = project_id.clone();
        move || {
            let _refresh = refresh();
            let _revision = revision();
            let project_id = project_id.clone();
            async move { load_failures(&project_id).await }
        }
    });
    let queue = use_resource({
        let project_id = project_id.clone();
        move || {
            let _refresh = refresh();
            let _revision = revision();
            let project_id = project_id.clone();
            async move { crate::board_run_queue::summary(&project_id).await }
        }
    });
    let runs = use_resource(move || {
        let _refresh = refresh();
        let _revision = revision();
        async move { load_runs().await }
    });
    let verification = use_resource(move || {
        let _refresh = refresh();
        async move { verification::summary().await }
    });
    let usage = use_resource(use_reactive!(|range| {
        let _refresh = refresh();
        let (from, to) = range.observability_bounds();
        async move { load_model_usage(from, to).await }
    }));
    let refreshed = move |_| {
        refresh.with_mut(|value| *value = value.saturating_add(1));
        revision.with_mut(|value| *value = value.saturating_add(1));
    };

    rsx! {
        section { class: "operations", aria_labelledby: "operations-heading", "data-testid": "operations-panel",
            header { class: "operations-header",
                div {
                    h2 { id: "operations-heading", "Operations" }
                    p { class: "muted", "Live queue, active agents, failure and verification status with observed model usage." }
                }
                span { class: "connection", "data-live": "{connected()}", if connected() { "Live updates connected" } else { "Connecting to live updates…" } }
                button { r#type: "button", onclick: refreshed, "Refresh operations" }
            }
            div { class: "operations-grid",
                section { class: "operations-card", aria_labelledby: "operations-queue-heading",
                    h3 { id: "operations-queue-heading", "Queue & capacity" }
                    match &*queue.read() {
                        None => rsx! { p { role: "status", "Loading queue…" } },
                        Some(Err(error)) => rsx! { ErrorNotice { message: format!("Queue unavailable: {error}") } },
                        Some(Ok(queue)) => queue_summary(*queue),
                    }
                    Link { to: crate::Route::Work { project_id: project_id.clone(), item: None }, "Open work queue" }
                }
                section { class: "operations-card", aria_labelledby: "operations-runs-heading",
                    h3 { id: "operations-runs-heading", "Controller-wide running agents" }
                    match &*runs.read() {
                        None => rsx! { p { role: "status", "Loading active runs…" } },
                        Some(Err(error)) => rsx! { ErrorNotice { message: format!("Active runs unavailable: {error}") } },
                        Some(Ok(runs)) if runs.runs.is_empty() && !runs.truncated => rsx! { p { class: "muted", "No agent runs are active." } },
                        Some(Ok(runs)) => {
                            let noun = if runs.runs.len() == 1 { "run" } else { "runs" };
                            rsx! {
                                p { "{runs.runs.len()} active {noun} shown" }
                                if runs.truncated { p { class: "muted", "Showing up to 100 runs; additional active runs may be omitted." } }
                                if runs.runs.is_empty() { p { class: "muted", "No visible runs among the runs shown." } }
                                ul { class: "operations-list",
                                    for run in &runs.runs {
                                        li { key: "{run.run_id}",
                                            code { "{run.run_id}" }
                                            if let Some(resource) = &run.resource_id { span { class: "muted", " · resource {resource}" } }
                                            span { class: "muted", " · thread {run.thread_id}" }
                                        }
                                    }
                                }
                            }
                        },
                    }
                }
                section { class: "operations-card", aria_labelledby: "operations-failures-heading",
                    h3 { id: "operations-failures-heading", "Failures" }
                    match &*failures.read() {
                        None => rsx! { p { role: "status", "Loading failed automation…" } },
                        Some(Err(error)) => rsx! { ErrorNotice { message: format!("Failure summary unavailable: {error}") } },
                        Some(Ok((open, unread))) => rsx! {
                            p { class: "operations-number", "{open}" }
                            p { class: "muted", "Open failed automations · {unread} unread" }
                        },
                    }
                    Link { to: Route::Attention { project_id: project_id.clone() }, "Review failures and blockers" }
                }
                section { class: "operations-card", aria_labelledby: "operations-verification-heading",
                    h3 { id: "operations-verification-heading", "Verification" }
                    match &*verification.read() {
                        None => rsx! { p { role: "status", "Loading verification status…" } },
                        Some(Err(error)) => rsx! { ErrorNotice { message: format!("Verification status unavailable: {error}") } },
                        Some(Ok((enabled, running, certificate, error))) => {
                            verification_summary(*enabled, *running, *certificate, error.as_deref())
                        },
                    }
                    Link { to: Route::Settings { project_id: project_id.clone(), section: "verification".into() }, "Verification settings" }
                }
                section { class: "operations-card operations-economics", aria_labelledby: "operations-economics-heading",
                    h3 { id: "operations-economics-heading", "Model economics · selected period" }
                    match &*usage.read() {
                        None => rsx! { p { role: "status", "Loading observed model usage…" } },
                        Some(Err(error)) => rsx! { ErrorNotice { message: format!("Model usage unavailable: {error}") } },
                        Some(Ok(response)) => usage_summary(response),
                    }
                }
                section { class: "operations-card", aria_labelledby: "operations-settings-heading",
                    h3 { id: "operations-settings-heading", "Factory settings" }
                    ul { class: "operations-links",
                        li { Link { to: Route::Settings { project_id: project_id.clone(), section: "models".into() }, "Models and providers" } }
                        li { Link { to: Route::Settings { project_id: project_id.clone(), section: "factory-details".into() }, "Factory details" } }
                        li { Link { to: Route::Settings { project_id: project_id.clone(), section: "repositories".into() }, "Repositories and environment" } }
                    }
                }
            }
        }
    }
}

fn queue_summary(queue: QueueCounts) -> Element {
    let slots = queue.slots;
    let saturated = queue.capacity_saturated();
    let interactive_saturated = queue.interactive_capacity_saturated();
    rsx! {
        dl { class: "operations-stats",
            div { dt { "Queued" } dd { "{queue.queued}" } }
            div { dt { "Claimed" } dd { "{queue.claimed}" } }
            div { dt { "Automated" } dd { "{queue.automated}" } }
            div { dt { "Interactive" } dd { "{queue.interactive}" } }
        }
        if let Some(slots) = slots {
            p { class: "muted", "{slots.in_use} of {slots.cap} run slots · {slots.interactive.in_use} of {slots.interactive.cap} reply slots" }
            if saturated { p { class: "operations-status warning", role: "status", "Queued work is waiting at run-slot capacity." } }
            if interactive_saturated { p { class: "operations-status warning", role: "status", "Interactive replies are waiting at reply-slot capacity." } }
        } else {
            p { class: "muted", "Worker slot capacity is not reported." }
        }
    }
}

fn verification_summary(
    enabled: bool,
    running: bool,
    certificate: Option<(bool, usize, usize, usize, usize)>,
    error: Option<&str>,
) -> Element {
    if !enabled {
        return rsx! { p { class: "muted", "Verification is not configured." } };
    }
    if let Some(error) = error {
        return rsx! { p { class: "error", role: "alert", "Verification status: {error}" } };
    }
    match (running, certificate) {
        (true, _) => rsx! { p { role: "status", "Verification review is running." } },
        (false, Some((approved, reviewers_approved, reviewers_total, critical, high))) => rsx! {
            p { class: if approved { "operations-status good" } else { "operations-status warning" },
                if approved { "Approved" } else { "Review found issues" }
            }
            p { class: "muted", "{reviewers_approved}/{reviewers_total} reviewers approved · {critical} critical · {high} high findings" }
        },
        (false, None) => rsx! { p { class: "muted", "No verification certificate yet." } },
    }
}

fn usage_summary(response: &UsageResponse) -> Element {
    if response.rows.is_empty() {
        return rsx! { p { class: "muted", "No observed model calls in this period." } };
    }
    let unpriced = response
        .rows
        .iter()
        .filter(|row| row.measures.cost.is_none())
        .count();
    rsx! {
        if unpriced > 0 {
            p { class: "muted", "Cost is reported only when provider telemetry includes comparable pricing; {unpriced} model groups have no comparable total." }
        }
        div { class: "operations-table-wrap",
            table { class: "overview-table operations-usage",
                caption { "Model calls, tokens and reported costs" }
                thead { tr {
                    th { scope: "col", "Provider / model" }
                    th { scope: "col", "Calls" }
                    th { scope: "col", "Input / output tokens" }
                    th { scope: "col", "Reported cost" }
                    th { scope: "col", "Errors" }
                } }
                tbody {
                    for row in &response.rows {
                        tr { key: "{row.dimensions.provider.as_deref().unwrap_or_default()}/{row.dimensions.model.as_deref().unwrap_or_default()}",
                            th { scope: "row",
                                {row.dimensions.provider.as_deref().unwrap_or("Unknown provider")}
                                " / "
                                {row.dimensions.model.as_deref().unwrap_or("Unknown model")}
                            }
                            td { {whole_number(row.measures.calls)} }
                            td { "{whole_number(row.measures.input_tokens)} / {whole_number(row.measures.output_tokens)}" }
                            td { {cost_label(row.measures.cost, row.cost.as_ref())} }
                            td { {whole_number(row.measures.errors)} }
                        }
                    }
                }
            }
        }
        if response.truncated { p { class: "muted", "Showing the 100 highest reported-cost model groups." } }
        p { class: "muted", "Reported costs and token totals come from provider usage telemetry; missing or mixed pricing is not treated as zero." }
    }
}

fn whole_number(value: Option<f64>) -> String {
    value
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map_or_else(|| "—".into(), |value| format!("{value:.0}"))
}

fn cost_label(cost: Option<f64>, evidence: Option<&CostEvidence>) -> String {
    let unit = evidence.and_then(|evidence| evidence.unit.as_deref());
    if unit == Some("mixed") {
        return "Mixed units".into();
    }
    let Some(cost) = cost.filter(|cost| cost.is_finite() && *cost >= 0.0) else {
        return "Not reported".into();
    };
    let coverage = evidence
        .and_then(|evidence| evidence.coverage)
        .filter(|coverage| coverage.is_finite() && (0.0..=1.0).contains(coverage))
        .map(|coverage| format!(" · {:.0}% priced", coverage * 100.0))
        .unwrap_or_default();
    let Some(unit) = unit else {
        return format!("Unit unavailable{coverage}");
    };
    if unit == "mixed" {
        return "Mixed units".into();
    }
    format!("{cost:.4} {unit}{coverage}")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{ActiveRuns, CostEvidence, cost_label, whole_number};

    #[test]
    fn active_runs_deserialize_the_controller_wire_schema() {
        let response: ActiveRuns = serde_json::from_value(json!({
            "runs": [{
                "runId": "run-17",
                "resourceId": "project-3",
                "threadId": "thread-9"
            }]
        }))
        .expect("controller active-run schema should deserialize");
        assert_eq!(response.runs.len(), 1);
        assert_eq!(response.runs[0].run_id, "run-17");
        assert_eq!(response.runs[0].resource_id.as_deref(), Some("project-3"));
        assert_eq!(response.runs[0].thread_id, "thread-9");
        assert!(!response.truncated);

        let empty: ActiveRuns = serde_json::from_value(json!({"runs":[]}))
            .expect("empty active-run response should deserialize");
        assert!(empty.runs.is_empty());
        assert!(!empty.truncated);

        let limited: ActiveRuns = serde_json::from_value(json!({"runs":[],"truncated":true}))
            .expect("truncated active-run response should deserialize");
        assert!(limited.truncated);
    }

    #[test]
    fn cost_uses_only_reported_units_and_pricing_coverage() {
        let usd = CostEvidence {
            coverage: Some(0.5),
            unit: Some("USD".into()),
        };
        assert_eq!(
            cost_label(Some(1.25), Some(&usd)),
            "1.2500 USD · 50% priced"
        );
        let unknown_unit_partial_price = CostEvidence {
            coverage: Some(0.5),
            unit: None,
        };
        assert_eq!(
            cost_label(Some(1.25), Some(&unknown_unit_partial_price)),
            "Unit unavailable · 50% priced"
        );
        let mixed = CostEvidence {
            coverage: None,
            unit: Some("mixed".into()),
        };
        assert_eq!(cost_label(None, Some(&mixed)), "Mixed units");
        assert_eq!(cost_label(None, None), "Not reported");
        assert_eq!(cost_label(Some(f64::NAN), None), "Not reported");
    }

    #[test]
    fn unsafe_or_missing_usage_numbers_are_not_presented_as_zero() {
        assert_eq!(whole_number(None), "—");
        assert_eq!(whole_number(Some(-1.0)), "—");
        assert_eq!(whole_number(Some(f64::INFINITY)), "—");
        assert_eq!(whole_number(Some(2.4)), "2");
    }
}
