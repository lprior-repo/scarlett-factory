use crate::api::{PROJECTS, encode};
use dioxus::prelude::*;
use serde::Deserialize;

use crate::{
    ErrorNotice,
    api::{self, ApiError},
};

const NOT_AVAILABLE: &str = "No data";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Range {
    from: String,
    to: String,
}

impl Range {
    fn query(&self) -> String {
        let mut parts = Vec::new();
        if !self.from.is_empty() {
            parts.push(format!("from={}", encode(&self.from)));
        }
        if !self.to.is_empty() {
            parts.push(format!("to={}", encode(&self.to)));
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!("?{}", parts.join("&"))
        }
    }

    fn is_reversed(&self) -> bool {
        !self.from.is_empty() && !self.to.is_empty() && self.from > self.to
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Metrics {
    days_covered: u64,
    throughput: Vec<DayCount>,
    lead_time: LeadTime,
    wip_total: u64,
    source_mix: Vec<SourceCount>,
    agent_coverage: Vec<StageCoverage>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct DayCount {
    date: String,
    count: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct LeadTime {
    median_ms: Option<f64>,
    p90_ms: Option<f64>,
    samples: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct SourceCount {
    source: String,
    count: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct StageCoverage {
    stage: String,
    passes: u64,
    by_agent: u64,
    outcomes: Outcomes,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Outcomes {
    done: u64,
    canceled: u64,
    reworked: u64,
    in_flight: u64,
}

#[derive(Deserialize)]
struct MetricsResponse {
    metrics: Metrics,
}

#[derive(Deserialize)]
struct ThresholdsResponse {
    thresholds: Vec<f64>,
}

fn metrics_url(project: &str, range: &Range) -> String {
    format!("{PROJECTS}/{}/metrics{}", encode(project), range.query())
}

async fn load_thresholds(project: &str) -> Result<Vec<f64>, ApiError> {
    let url = format!("{PROJECTS}/{}/health/thresholds", encode(project));
    Ok(api::get::<ThresholdsResponse>(&url).await?.thresholds)
}

fn duration_ms(ms: f64) -> String {
    if !ms.is_finite() || ms < 0.0 {
        return NOT_AVAILABLE.to_owned();
    }
    let hours = ms / 3_600_000.0;
    if ms < 60_000.0 {
        format!("{:.1} s", ms / 1000.0)
    } else if hours < 1.0 {
        format!("{:.0} min", ms / 60_000.0)
    } else if hours < 48.0 {
        format!("{hours:.1} h")
    } else {
        format!("{:.1} d", hours / 24.0)
    }
}

fn optional_duration(ms: Option<f64>) -> String {
    ms.map_or_else(|| NOT_AVAILABLE.to_owned(), duration_ms)
}

fn coverage(by_agent: u64, passes: u64) -> String {
    if passes == 0 {
        return NOT_AVAILABLE.to_owned();
    }
    format!("{:.0}%", by_agent as f64 / passes as f64 * 100.0)
}

fn threshold_label(index: usize) -> String {
    format!("Threshold {}", index + 1)
}

#[component]
pub(super) fn OverviewScreen(project_id: String) -> Element {
    let mut draft = use_signal(Range::default);
    let mut applied = use_signal(Range::default);

    let metrics_url = metrics_url(&project_id, &applied.read());
    let thresholds = use_resource(use_reactive!(|project_id| async move {
        load_thresholds(&project_id).await
    }));

    let reversed = draft.read().is_reversed();
    let thresholds = thresholds.read();

    rsx! {
        main { class: "overview", "data-testid": "factory-overview",
            header { class: "overview-header",
                h1 { "Metrics" }
                p { "Delivery and lead time for this factory" }
            }
            form { class: "overview-range", "aria-label": "Metrics date range",
                onsubmit: move |event| {
                    event.prevent_default();
                    let next = draft();
                    if next.is_reversed() {
                        return;
                    }
                    applied.set(next);
                },
                span { class: "range-caption", "Date range" }
                label { r#for: "overview-from", "From" }
                input {
                    id: "overview-from", name: "from", r#type: "date",
                    value: "{draft().from}",
                    oninput: move |event| draft.with_mut(|range| range.from = event.value()),
                }
                label { r#for: "overview-to", "To" }
                input {
                    id: "overview-to", name: "to", r#type: "date",
                    value: "{draft().to}",
                    oninput: move |event| draft.with_mut(|range| range.to = event.value()),
                }
                button { r#type: "submit", disabled: reversed, "Apply range" }
                button {
                    r#type: "button",
                    onclick: move |_| {
                        draft.set(Range::default());
                        applied.set(Range::default());
                    },
                    "Clear range"
                }
                if reversed {
                    p { class: "error", role: "alert", "From must be on or before To." }
                }
            }
            for url in [metrics_url] {
                ScopedMetrics { key: "{url}", url }
            }
            crate::flow_snapshot::FlowSnapshot {}
            section { class: "outcome-status", aria_labelledby: "outcome-status-heading",
                h2 { id: "outcome-status-heading", "Outcome scoreboard" }
                p { class: "muted", "Delivery metrics describe work completed. They do not prove an outcome." }
                dl { class: "outcome-sources",
                    dt { "Goals and verified key results" } dd { "Not connected" }
                    dt { "Outcome change and bet verdicts" } dd { "Not connected" }
                    dt { "Plan vs actual and budget" } dd { "Not connected" }
                }
                Link { to: crate::Route::Attention { project_id: project_id.clone() }, "Open Needs Attention" }
            }
            section { class: "overview-thresholds", "aria-labelledby": "overview-thresholds-title",
                h2 { id: "overview-thresholds-title", "Queue-health thresholds" }
                match &*thresholds {
                    None => rsx! { p { role: "status", "Loading thresholds…" } },
                    Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
                    Some(Ok(values)) if values.is_empty() => rsx! {
                        p { class: "muted", "No queue-health thresholds are configured." }
                    },
                    Some(Ok(values)) => rsx! {
                        table { class: "overview-table",
                            caption { "Queue-health thresholds" }
                            thead { tr {
                                th { scope: "col", "Threshold" }
                                th { scope: "col", "Seconds" }
                                th { scope: "col", "Duration" }
                            } }
                            tbody {
                                for (index, seconds) in values.iter().enumerate() {
                                    tr { key: "{index}",
                                        th { scope: "row", "{threshold_label(index)}" }
                                        td { "{seconds}" }
                                        td { {duration_ms(seconds * 1000.0)} }
                                    }
                                }
                            }
                        }
                    },
                }
            }
        }
    }
}

#[component]
fn ScopedMetrics(url: String) -> Element {
    let metrics = use_resource(move || {
        let url = url.clone();
        async move {
            api::get::<MetricsResponse>(&url)
                .await
                .map(|body| body.metrics)
        }
    });
    let metrics = metrics.read();
    match &*metrics {
        None => rsx! { p { role: "status", "Loading metrics…" } },
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        Some(Ok(metrics)) => rsx! { MetricsBody { metrics: metrics.clone() } },
    }
}

#[component]
fn MetricsBody(metrics: Metrics) -> Element {
    let lead = metrics.lead_time;
    let completed = metrics
        .throughput
        .iter()
        .fold(0_u64, |total, day| total.saturating_add(day.count));
    let day_max = metrics
        .throughput
        .iter()
        .map(|day| day.count)
        .max()
        .unwrap_or(1)
        .max(1);
    rsx! {
        section { class: "overview-summary", "aria-labelledby": "overview-summary-title",
            h2 { id: "overview-summary-title", class: "visually-hidden", "Summary" }
            dl { class: "metrics-tiles",
                div { dt { "Completed in period" } dd { "{completed}" } }
                div { dt { "Work in progress" } dd { "{metrics.wip_total}" } }
                div { dt { "Median lead time" } dd { {optional_duration(lead.median_ms)} } }
                div { dt { "P90 lead time" } dd { {optional_duration(lead.p90_ms)} } }
            }
            p { class: "muted metrics-sample", "{metrics.days_covered} days covered · {lead.samples} lead-time samples" }
        }
        section { "aria-labelledby": "overview-throughput-title",
            h2 { id: "overview-throughput-title", "Completions by day" }
            if metrics.throughput.is_empty() {
                p { class: "muted", "No days fall inside this window." }
            } else {
                table { class: "overview-table",
                    caption { class: "visually-hidden", "Completions per UTC day" }
                    thead { tr {
                        th { scope: "col", "Day (UTC)" }
                        th { scope: "col", "Completed" }
                        th { scope: "col", class: "visually-hidden", "Relative volume" }
                    } }
                    tbody {
                        for day in metrics.throughput.iter() {
                            tr { key: "{day.date}",
                                th { scope: "row", "{day.date}" }
                                td { "{day.count}" }
                                    td { class: "metrics-volume", meter { min: "0", max: "{day_max}", value: "{day.count}", aria_label: "Completed on {day.date}" } }
                            }
                        }
                    }
                }
            }
        }
        section { "aria-labelledby": "overview-lead-title",
            h2 { id: "overview-lead-title", "Lead time" }
            if lead.samples == 0 {
                p { class: "muted", "No completions in this window." }
            }
            table { class: "overview-table",
                caption { "Card creation to completion" }
                thead { tr {
                    th { scope: "col", "Measure" }
                    th { scope: "col", "Value" }
                } }
                tbody {
                    tr {
                        th { scope: "row", "Median" }
                        td { {optional_duration(lead.median_ms)} }
                    }
                    tr {
                        th { scope: "row", "90th percentile" }
                        td { {optional_duration(lead.p90_ms)} }
                    }
                    tr {
                        th { scope: "row", "Samples" }
                        td { "{lead.samples}" }
                    }
                }
            }
        }
        section { "aria-labelledby": "overview-sources-title",
            h2 { id: "overview-sources-title", "Source mix" }
            if metrics.source_mix.is_empty() {
                p { class: "muted", "No cards were created in this window." }
            } else {
                table { class: "overview-table",
                    caption { "Cards created by source" }
                    thead { tr {
                        th { scope: "col", "Source" }
                        th { scope: "col", "Cards created" }
                    } }
                    tbody {
                        for source in metrics.source_mix.iter() {
                            tr { key: "{source.source}",
                                th { scope: "row", "{source.source}" }
                                td { "{source.count}" }
                            }
                        }
                    }
                }
            }
        }
        section { "aria-labelledby": "overview-coverage-title",
            h2 { id: "overview-coverage-title", "Agent coverage by stage" }
            if metrics.agent_coverage.is_empty() {
                p { class: "muted", "No stage passes ended in this window." }
            } else {
                table { class: "overview-table",
                    caption { "First stage passes that ended in this window" }
                    thead { tr {
                        th { scope: "col", "Stage" }
                        th { scope: "col", "First passes" }
                        th { scope: "col", "Agent-finished" }
                        th { scope: "col", "Agent coverage" }
                        th { scope: "col", "Done" }
                        th { scope: "col", "Canceled" }
                        th { scope: "col", "Reworked" }
                        th { scope: "col", "In flight" }
                    } }
                    tbody {
                        for stage in metrics.agent_coverage.iter() {
                            tr { key: "{stage.stage}",
                                th { scope: "row", "{stage.stage}" }
                                td { "{stage.passes}" }
                                td { "{stage.by_agent}" }
                                td { {coverage(stage.by_agent, stage.passes)} }
                                td { "{stage.outcomes.done}" }
                                td { "{stage.outcomes.canceled}" }
                                td { "{stage.outcomes.reworked}" }
                                td { "{stage.outcomes.in_flight}" }
                            }
                        }
                    }
                }
            }
        }
    }
}
