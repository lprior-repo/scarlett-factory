use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;

use crate::{api, api::ApiError, feed, routes::Route, settings::verification, shell::ErrorNotice};
use scarlett_core::operations::{QueueCounts, QueueSlots};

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

async fn load_runs(project: &str) -> Result<ActiveRuns, ApiError> {
    api::get_project(&format!("/api/agent-controller/{CONTROLLER}/active-runs"), project).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttentionPage {
    #[serde(default)]
    kinds: BTreeMap<String, AttentionCounts>,
}

#[derive(Deserialize)]
struct AttentionCounts {
    open: u64,
    unread: u64,
}

async fn load_attention(project: &str) -> Result<AttentionPage, ApiError> {
    api::get(&format!(
        "{}/attention?view=open",
        api::project_path(project)
    ))
    .await
}

fn kind_counts(page: &AttentionPage, kind: &str) -> (u64, u64) {
    page.kinds
        .get(kind)
        .map_or((0, 0), |counts| (counts.open, counts.unread))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueSnapshot {
    queued_count: u64,
    queued_by_lane: QueuedByLane,
    #[serde(default)]
    claimed: Vec<serde_json::Value>,
    #[serde(default)]
    queued: Vec<QueuedRun>,
    #[serde(default)]
    slots: Option<QueueSlots>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueuedByLane {
    automated: u64,
    interactive: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueuedRun {
    #[serde(rename = "queuedSince")]
    queued_since: String,
}

impl QueueSnapshot {
    fn counts(&self) -> QueueCounts {
        QueueCounts {
            queued: self.queued_count,
            claimed: self.claimed.len() as u64,
            automated: self.queued_by_lane.automated,
            interactive: self.queued_by_lane.interactive,
            slots: self.slots,
        }
    }
}

/// The server emits every `queuedSince` in the same fixed-width UTC RFC 3339
/// shape, so the lexicographic minimum is the oldest listed run.
fn oldest_queued_since(queued: &[QueuedRun]) -> Option<&str> {
    queued.iter().map(|run| run.queued_since.as_str()).min()
}

async fn load_queue_snapshot(project: &str) -> Result<QueueSnapshot, ApiError> {
    api::get(&format!("{}/run-queue", api::project_path(project))).await
}

#[derive(Deserialize)]
struct UsageResponse {
    rows: Vec<UsageRow>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ObservabilityCapabilities {
    observability_storage_type: serde_json::Value,
    capabilities: Option<ObservabilityCapabilityFlags>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ObservabilityCapabilityFlags {
    #[serde(default)]
    span_aggregate: Option<bool>,
}

impl ObservabilityCapabilities {
    fn collection_off(&self) -> bool {
        self.observability_storage_type.is_null()
    }

    fn span_aggregate_enabled(&self) -> bool {
        self.capabilities
            .as_ref()
            .and_then(|capabilities| capabilities.span_aggregate)
            == Some(true)
    }
}

enum ModelUsageState {
    CollectionOff,
    CapabilityUnknown,
    CapabilityUnavailable(String),
    AggregateUnavailable(String),
    Enabled(UsageResponse),
}

enum UsagePresentation<'a> {
    CollectionOff,
    CapabilityUnknown,
    CapabilityUnavailable(&'a str),
    AggregateUnavailable(&'a str),
    NoObservedCalls,
    Observed(&'a UsageResponse),
}

fn usage_presentation(state: &ModelUsageState) -> UsagePresentation<'_> {
    match state {
        ModelUsageState::CollectionOff => UsagePresentation::CollectionOff,
        ModelUsageState::CapabilityUnknown => UsagePresentation::CapabilityUnknown,
        ModelUsageState::CapabilityUnavailable(error) => {
            UsagePresentation::CapabilityUnavailable(error)
        }
        ModelUsageState::AggregateUnavailable(error) => {
            UsagePresentation::AggregateUnavailable(error)
        }
        ModelUsageState::Enabled(response) if response.rows.is_empty() => {
            UsagePresentation::NoObservedCalls
        }
        ModelUsageState::Enabled(response) => UsagePresentation::Observed(response),
    }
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

async fn load_observability_capabilities(
    project: &str,
) -> Result<ObservabilityCapabilities, ApiError> {
    api::get_project("/api/observability/capabilities", project).await
}

async fn load_model_usage(
    project: &str,
    from: String,
    to: String,
) -> Result<UsageResponse, ApiError> {
    api::post_project(
        "/api/observability/spans/aggregate",
        project,
        &json!({
            "timeRange": {"from": from, "to": to},
            "groupBy": ["provider", "model"],
            "where": {
                "op": "eq",
                "left": {"path": "spanType"},
                "right": {"literal": "model_generation"}
            },
            "measures": ["count", "tokens.input.sum", "tokens.output.sum", "cost.sum", "errorCount"],
            "orderBy": {"field": "cost.sum", "direction": "desc"},
            "limit": 100
        }),
    )
    .await
}

async fn load_model_usage_state(project: &str, from: String, to: String) -> ModelUsageState {
    let capabilities = match load_observability_capabilities(project).await {
        Ok(capabilities) => capabilities,
        Err(error) => return ModelUsageState::CapabilityUnavailable(error.to_string()),
    };
    if capabilities.collection_off() {
        return ModelUsageState::CollectionOff;
    }
    if !capabilities.span_aggregate_enabled() {
        return ModelUsageState::CapabilityUnknown;
    }
    match load_model_usage(project, from, to).await {
        Ok(response) => ModelUsageState::Enabled(response),
        Err(error) => ModelUsageState::AggregateUnavailable(error.to_string()),
    }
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
            async move { load_attention(&project_id).await }
        }
    });
    let queue = use_resource({
        let project_id = project_id.clone();
        move || {
            let _refresh = refresh();
            let _revision = revision();
            let project_id = project_id.clone();
            async move { load_queue_snapshot(&project_id).await }
        }
    });
    let runs = use_resource({
        let project_id = project_id.clone();
        move || {
            let _refresh = refresh();
            let _revision = revision();
            let project_id = project_id.clone();
            async move { load_runs(&project_id).await }
        }
    });
    let verification = use_resource({
        let project_id = project_id.clone();
        move || {
            let _refresh = refresh();
            let project_id = project_id.clone();
            async move { verification::summary(&project_id).await }
        }
    });
    let usage_project_id = project_id.clone();
    let usage = use_resource(use_reactive!(|range| {
        let _refresh = refresh();
        let project_id = usage_project_id.clone();
        let (from, to) = range.observability_bounds();
        async move { load_model_usage_state(&project_id, from, to).await }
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
                    p { class: "muted", "Live queue age, blocked work, active agents, verification status and observed Factory run usage." }
                }
                crate::ui::LiveStatus { connected: connected() }
                crate::ui::Button { icon: crate::ui::Icon::Refresh, onclick: refreshed, "Refresh operations" }
            }
            div { class: "operations-grid",
                crate::ui::Panel { class: "operations-card", heading: "operations-queue-heading",
                    h3 { id: "operations-queue-heading", "Queue & capacity" }
                    match &*queue.read() {
                        None => rsx! { p { role: "status", "Loading queue…" } },
                        Some(Err(error)) => rsx! { ErrorNotice { message: format!("Queue unavailable: {error}") } },
                        Some(Ok(snapshot)) => {
                            let counts = snapshot.counts();
                            let oldest = oldest_queued_since(&snapshot.queued).and_then(|since| {
                                let age = crate::dates::queue_time(since, &js_sys::Date::new_0());
                                (!age.is_empty()).then_some((since, age))
                            });
                            let unlisted =
                                counts.queued.saturating_sub(snapshot.queued.len() as u64);
                            rsx! {
                                {queue_summary(counts)}
                                if counts.queued > 0 {
                                    if let Some((since, age)) = oldest {
                                        p { class: "muted", "Oldest listed queue entry: "
                                            time { datetime: "{since}", "{age}" }
                                        }
                                    }
                                    if unlisted > 0 {
                                        p { class: "muted", "{unlisted} more queued runs are not listed here." }
                                    }
                                }
                            }
                        }
                    }
                    Link { to: crate::routes::Route::Work { project_id: project_id.clone(), item: None }, "Open work queue" }
                }
                crate::ui::Panel { class: "operations-card", heading: "operations-runs-heading",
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
                crate::ui::Panel { class: "operations-card", heading: "operations-failures-heading",
                    h3 { id: "operations-failures-heading", "Blocked work & failures" }
                    match &*failures.read() {
                        None => rsx! { p { role: "status", "Loading blocked work…" } },
                        Some(Err(error)) => rsx! { ErrorNotice { message: format!("Blocked work summary unavailable: {error}") } },
                        Some(Ok(page)) => {
                            let failed = kind_counts(page, "automation-failed");
                            let proposed = kind_counts(page, "automation-proposed");
                            let waiting = kind_counts(page, "agent-waiting");
                            rsx! {
                                p { class: "operations-number", "{failed.0}" }
                                p { class: "muted", "Open failed automations · {failed.1} unread" }
                                if proposed.0 > 0 {
                                    p { class: "muted", "{proposed.0} proposed automations await a decision · {proposed.1} unread" }
                                }
                                if waiting.0 > 0 {
                                    p { class: "muted", "{waiting.0} agents are waiting for input · {waiting.1} unread" }
                                }
                                if failed.0 == 0 && proposed.0 == 0 && waiting.0 == 0 {
                                    p { class: "muted", "No blocked work is open." }
                                }
                            }
                        }
                    }
                    Link { to: Route::Attention { project_id: project_id.clone() }, "Review failures and blockers" }
                }
                crate::ui::Panel { class: "operations-card", heading: "operations-verification-heading",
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
                crate::ui::Panel { class: "operations-card operations-economics", heading: "operations-economics-heading",
                    h3 { id: "operations-economics-heading", "Observed Factory run usage · selected period" }
                    match &*usage.read() {
                        None => rsx! { p { role: "status", "Loading observability capability status…" } },
                        Some(state) => match usage_presentation(state) {
                            UsagePresentation::CollectionOff => rsx! {
                                p { class: "muted", "Local observability collection is off. Enable SCARLETT_LOCAL_OBSERVABILITY to collect Factory run usage." }
                            },
                            UsagePresentation::CapabilityUnavailable(error) => rsx! {
                                ErrorNotice { message: format!("Observability capability status unavailable: {error}") }
                            },
                            UsagePresentation::CapabilityUnknown => rsx! {
                                p { class: "muted", "Factory run usage is unavailable because span aggregation is not enabled or its status is unknown." }
                            },
                            UsagePresentation::AggregateUnavailable(error) => rsx! {
                                ErrorNotice { message: format!("Observed Factory run usage unavailable: {error}") }
                            },
                            UsagePresentation::NoObservedCalls => rsx! {
                                p { class: "muted", "No observed Factory run calls in this period." }
                            },
                            UsagePresentation::Observed(response) => usage_summary(response),
                        },
                    }
                }
                crate::ui::Panel { class: "operations-card", heading: "operations-settings-heading",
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
    certificate: Option<(verification::Outcome, usize, usize, usize, usize)>,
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
        (false, Some((outcome, reviewers_approved, reviewers_total, critical, high))) => rsx! {
            p { class: if outcome == verification::Outcome::Approved { "operations-status good" } else { "operations-status warning" },
                "{outcome.heading()}"
            }
            if outcome == verification::Outcome::IncompleteEvidence {
                p { class: "error", role: "alert", "Reviewer evidence is incomplete; this certificate cannot approve the workspace." }
            }
            p { class: "muted", "{reviewers_approved}/{reviewers_total} reviewers approved · {critical} critical · {high} high findings" }
        },
        (false, None) => rsx! { p { class: "muted", "No verification certificate yet." } },
    }
}

fn usage_summary(response: &UsageResponse) -> Element {
    let (observed_without_cost, without_telemetry) = unpriced_groups(&response.rows);
    rsx! {
        p { class: "muted", "Observed Factory run model-generation spans in this period; these figures are not totals for all chat, agent, or workflow usage." }
        if observed_without_cost > 0 {
            p { class: "muted", "Usage is observed for {observed_without_cost} model groups without comparable pricing." }
        }
        if without_telemetry > 0 {
            p { class: "muted", "{without_telemetry} model groups report no usage telemetry in this period." }
        }
        div { class: "operations-table-wrap",
            table { class: "overview-table operations-usage",
                caption { "Observed Factory run span counts, tokens and reported costs" }
                thead { tr {
                    th { scope: "col", "Provider / model" }
                    th { scope: "col", "Spans" }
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

/// Splits model groups that report no usable cost into those with pricing
/// telemetry (usage seen, pricing absent or partial, or mixed units) and those
/// with none. The split uses the same evidence as `cost_label`, so a call count
/// or token total alone never counts as telemetry.
fn unpriced_groups(rows: &[UsageRow]) -> (usize, usize) {
    let mut observed = 0;
    let mut missing = 0;
    for row in rows {
        let evidence = row.cost.as_ref();
        let numeric_cost = valid_cost(row.measures.cost).is_some();
        if numeric_cost && matches!(reported_unit(evidence), Some(unit) if unit != "mixed") {
            continue;
        }
        if numeric_cost || reports_cost_telemetry(evidence) {
            observed += 1;
        } else {
            missing += 1;
        }
    }
    (observed, missing)
}

fn valid_cost(cost: Option<f64>) -> Option<f64> {
    cost.filter(|cost| cost.is_finite() && *cost >= 0.0)
}

fn valid_coverage(evidence: Option<&CostEvidence>) -> Option<f64> {
    evidence
        .and_then(|evidence| evidence.coverage)
        .filter(|coverage| coverage.is_finite() && (0.0..=1.0).contains(coverage))
}

fn reported_unit(evidence: Option<&CostEvidence>) -> Option<&str> {
    evidence
        .and_then(|evidence| evidence.unit.as_deref())
        .map(str::trim)
        .filter(|unit| !unit.is_empty())
}

fn reports_cost_telemetry(evidence: Option<&CostEvidence>) -> bool {
    reported_unit(evidence) == Some("mixed") || valid_coverage(evidence).is_some()
}

fn whole_number(value: Option<f64>) -> String {
    value
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map_or_else(
            || "—".into(),
            |value| format!("{:.0}", if value == 0.0 { 0.0 } else { value }),
        )
}

fn cost_label(cost: Option<f64>, evidence: Option<&CostEvidence>) -> String {
    let unit = reported_unit(evidence);
    if unit == Some("mixed") {
        return "Mixed units".into();
    }
    let coverage = valid_coverage(evidence);
    let Some(cost) = valid_cost(cost) else {
        return match coverage {
            Some(0.0) => "Usage seen · no pricing".into(),
            Some(coverage) => format!("Not reported · {} priced", priced_percentage(coverage)),
            None => "No usage telemetry".into(),
        };
    };
    let Some(unit) = unit else {
        return format!("Unit unavailable{}", priced_suffix(coverage));
    };
    if cost > 0.0 && cost < 0.0001 {
        format!("<0.0001 {unit}{}", priced_suffix(coverage))
    } else {
        format!("{cost:.4} {unit}{}", priced_suffix(coverage))
    }
}

fn priced_suffix(coverage: Option<f64>) -> String {
    coverage
        .filter(|coverage| *coverage < 1.0)
        .map(|coverage| format!(" · {} priced", priced_percentage(coverage)))
        .unwrap_or_default()
}

fn priced_percentage(coverage: f64) -> String {
    if coverage == 0.0 {
        return "0%".into();
    }
    let percent = (coverage * 100.0).round_ties_even();
    if percent == 0.0 {
        "<1%".into()
    } else if coverage < 1.0 && percent == 100.0 {
        ">99%".into()
    } else {
        format!("{percent:.0}%")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        ActiveRuns, AttentionPage, CostEvidence, ModelUsageState, ObservabilityCapabilities,
        QueueSnapshot, UsagePresentation, UsageResponse, cost_label, kind_counts,
        oldest_queued_since, unpriced_groups, usage_presentation, whole_number,
    };

    #[test]
    fn collection_off_is_distinct_from_enabled_collection_with_no_observed_calls() {
        let off: ObservabilityCapabilities = serde_json::from_value(json!({
            "observabilityStorageType": null,
            "capabilities": {"spanAggregate": false}
        }))
        .expect("disabled observability capabilities should deserialize");
        let enabled: ObservabilityCapabilities = serde_json::from_value(json!({
            "observabilityStorageType": "pg",
            "capabilities": {"spanAggregate": true}
        }))
        .expect("enabled observability capabilities should deserialize");

        assert!(off.collection_off());
        assert!(!off.span_aggregate_enabled());
        assert!(!enabled.collection_off());
        assert!(enabled.span_aggregate_enabled());
        let historical = ObservabilityCapabilities {
            observability_storage_type: json!("pg"),
            capabilities: None,
        };
        assert!(!historical.collection_off());
        assert!(!historical.span_aggregate_enabled());

        let disabled = ModelUsageState::CollectionOff;
        let enabled_empty = ModelUsageState::Enabled(UsageResponse {
            rows: Vec::new(),
            truncated: false,
        });
        assert!(matches!(
            usage_presentation(&disabled),
            UsagePresentation::CollectionOff
        ));
        assert!(matches!(
            usage_presentation(&enabled_empty),
            UsagePresentation::NoObservedCalls
        ));
    }

    #[test]
    fn call_counts_alone_are_not_usage_telemetry() {
        let response: UsageResponse = serde_json::from_value(json!({"rows": [
            {"dimensions": {"provider": "a", "model": "calls-only"},
             "measures": {"count": 7}},
            {"dimensions": {"provider": "a", "model": "tokens-only"},
             "measures": {"count": 3, "tokens.input.sum": 10, "tokens.output.sum": 2}},
            {"dimensions": {"provider": "a", "model": "unpriced"},
             "measures": {"count": 2},
             "cost": {"coverage": 0.0, "unit": "USD"}},
            {"dimensions": {"provider": "a", "model": "mixed"},
             "measures": {"count": 2},
             "cost": {"coverage": null, "unit": "mixed"}},
            {"dimensions": {"provider": "a", "model": "priced"},
             "measures": {"count": 1, "cost.sum": 1.5},
             "cost": {"coverage": 1.0, "unit": "USD"}}
        ]}))
        .expect("usage schema should deserialize");
        // Two groups lack telemetry (and their cells say so); two report
        // pricing evidence without a usable cost.
        assert_eq!(unpriced_groups(&response.rows), (2, 2));
        assert_eq!(
            cost_label(
                response.rows[0].measures.cost,
                response.rows[0].cost.as_ref()
            ),
            "No usage telemetry"
        );
    }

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
        assert_eq!(cost_label(None, None), "No usage telemetry");
        assert_eq!(cost_label(Some(f64::NAN), None), "No usage telemetry");
        let unpriced_usage = CostEvidence {
            coverage: Some(0.0),
            unit: Some("USD".into()),
        };
        assert_eq!(
            cost_label(None, Some(&unpriced_usage)),
            "Usage seen · no pricing"
        );
        let partial_usage = CostEvidence {
            coverage: Some(0.4),
            unit: Some("USD".into()),
        };
        assert_eq!(
            cost_label(None, Some(&partial_usage)),
            "Not reported · 40% priced"
        );
        let fully_priced = CostEvidence {
            coverage: Some(1.0),
            unit: Some("USD".into()),
        };
        assert_eq!(cost_label(Some(2.5), Some(&fully_priced)), "2.5000 USD");
    }

    #[test]
    fn cost_labels_distinguish_nonzero_amounts_and_partial_pricing() {
        let full = CostEvidence {
            coverage: Some(1.0),
            unit: Some("USD".into()),
        };
        let low = CostEvidence {
            coverage: Some(0.001),
            unit: Some("USD".into()),
        };
        let high = CostEvidence {
            coverage: Some(0.999),
            unit: Some("USD".into()),
        };
        assert_eq!(cost_label(Some(0.0), Some(&full)), "0.0000 USD");
        assert_eq!(cost_label(Some(0.0001), Some(&full)), "0.0001 USD");
        assert_eq!(
            cost_label(Some(f64::MIN_POSITIVE), Some(&full)),
            "<0.0001 USD"
        );
        assert_eq!(
            cost_label(Some(0.00001), Some(&high)),
            "<0.0001 USD · >99% priced"
        );
        assert_eq!(
            cost_label(Some(1.25), Some(&low)),
            "1.2500 USD · <1% priced"
        );
        assert_eq!(cost_label(None, Some(&low)), "Not reported · <1% priced");
        assert_eq!(cost_label(None, Some(&high)), "Not reported · >99% priced");
        let unknown = CostEvidence {
            coverage: Some(0.001),
            unit: None,
        };
        assert_eq!(
            cost_label(Some(0.00001), Some(&unknown)),
            "Unit unavailable · <1% priced"
        );
    }

    #[test]
    fn usage_count_normalizes_both_signed_zero_values() {
        let row: super::UsageMeasures = serde_json::from_str(
            r#"{"count":-0.0,"tokens.input.sum":-0.0,"tokens.output.sum":0.0,"errorCount":-0.0}"#,
        )
        .unwrap();
        assert!(row.calls.is_some_and(|v| v == 0.0 && v.is_sign_negative()));
        assert!(
            row.input_tokens
                .is_some_and(|v| v == 0.0 && v.is_sign_negative())
        );
        assert!(
            row.output_tokens
                .is_some_and(|v| v == 0.0 && v.is_sign_positive())
        );
        assert!(row.errors.is_some_and(|v| v == 0.0 && v.is_sign_negative()));
        for value in [row.calls, row.input_tokens, row.output_tokens, row.errors] {
            assert_eq!(whole_number(value), "0");
        }
        assert_eq!(whole_number(Some(-f64::MIN_POSITIVE)), "—");
        assert_eq!(whole_number(Some(-f64::from_bits(1))), "—");
        assert_eq!(whole_number(Some(f64::NAN)), "—");
        assert_eq!(whole_number(Some(0.5)), "0");
        assert_eq!(whole_number(Some(1.5)), "2");
        assert_eq!(whole_number(Some(2.5)), "2");
        assert_eq!(whole_number(Some(42.0)), "42");
    }

    #[test]
    fn unsafe_or_missing_usage_numbers_are_not_presented_as_zero() {
        assert_eq!(whole_number(None), "—");
        assert_eq!(whole_number(Some(-1.0)), "—");
        assert_eq!(whole_number(Some(f64::INFINITY)), "—");
        assert_eq!(whole_number(Some(2.4)), "2");
    }

    #[test]
    fn queue_snapshot_reads_measured_ages_and_lane_counts() {
        let snapshot: QueueSnapshot = serde_json::from_value(json!({
            "queuedCount": 3,
            "queuedByLane": {"automated": 2, "interactive": 1},
            "claimed": [{}],
            "queued": [
                {"queuedSince": "2026-12-16T12:00:00.000Z"},
                {"queuedSince": "2026-12-16T09:30:00.000Z"},
                {"queuedSince": "2026-12-16T11:15:00.000Z"}
            ],
            "slots": {"scope": "server", "inUse": 1, "cap": 2,
                      "interactive": {"inUse": 0, "cap": 1}}
        }))
        .expect("run-queue schema should deserialize");
        let counts = snapshot.counts();
        assert_eq!(counts.queued, 3);
        assert_eq!(counts.claimed, 1);
        assert_eq!(counts.automated, 2);
        assert_eq!(counts.interactive, 1);
        assert_eq!(
            counts.slots.map(|slots| (slots.in_use, slots.cap)),
            Some((1, 2))
        );
        assert_eq!(
            oldest_queued_since(&snapshot.queued),
            Some("2026-12-16T09:30:00.000Z")
        );
    }

    #[test]
    fn attention_kinds_fall_back_to_zero_when_a_kind_is_absent() {
        let page: AttentionPage = serde_json::from_value(json!({
            "kinds": {"automation-failed": {"open": 2, "unread": 1}}
        }))
        .expect("attention schema should deserialize");
        assert_eq!(kind_counts(&page, "automation-failed"), (2, 1));
        assert_eq!(kind_counts(&page, "automation-proposed"), (0, 0));
        assert_eq!(kind_counts(&page, "agent-waiting"), (0, 0));
    }

    #[test]
    fn counts_unqualified_numeric_prices_without_treating_them_as_missing_usage() {
        let response: UsageResponse = serde_json::from_value(json!({"rows": [
            {"dimensions": {}, "measures": {"cost.sum": 1.25},
             "cost": {"coverage": 0.5, "unit": null}},
            {"dimensions": {}, "measures": {"cost.sum": 2.0},
             "cost": {"unit": " mixed "}},
            {"dimensions": {}, "measures": {"cost.sum": 0.5},
             "cost": {"coverage": 1.0, "unit": "   "}},
            {"dimensions": {}, "measures": {"cost.sum": 0.0}},
            {"dimensions": {}, "measures": {"cost.sum": 0.0},
             "cost": {"coverage": 1.0, "unit": " USD "}},
            {"dimensions": {}, "measures": {"count": 1}}
        ]}))
        .expect("synthetic usage rows should deserialize");
        assert_eq!(unpriced_groups(&response.rows), (4, 1));
        let labels: Vec<_> = response
            .rows
            .iter()
            .map(|row| cost_label(row.measures.cost, row.cost.as_ref()))
            .collect();
        assert_eq!(
            labels,
            [
                "Unit unavailable · 50% priced",
                "Mixed units",
                "Unit unavailable",
                "Unit unavailable",
                "0.0000 USD",
                "No usage telemetry",
            ]
        );
    }
}
