use dioxus::prelude::*;
use serde::Deserialize;

use crate::{
    api::{self, ApiError, PROJECTS, encode},
    shell::ErrorNotice,
};
use scarlett_core::operations::OutcomeCounts;

const NOT_AVAILABLE: &str = "Not measured";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Range {
    pub(crate) from: String,
    pub(crate) to: String,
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

    pub(crate) fn observability_bounds(&self) -> (String, String) {
        if self.from.is_empty() && self.to.is_empty() {
            let now = js_sys::Date::new_0().get_time();
            let from = iso_at(now - 30.0 * 86_400_000.0);
            let to = iso_at(now);
            return (from, to);
        }
        let to = if self.to.is_empty() {
            iso_at(js_sys::Date::new_0().get_time())
        } else {
            format!("{}T23:59:59.999Z", self.to)
        };
        let from = if self.from.is_empty() {
            let end = js_sys::Date::new(&wasm_bindgen::JsValue::from_str(&to)).get_time();
            iso_at(end - 30.0 * 86_400_000.0)
        } else {
            format!("{}T00:00:00.000Z", self.from)
        };
        (from, to)
    }
}

fn iso_at(ms: f64) -> String {
    js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms))
        .to_iso_string()
        .as_string()
        .unwrap_or_default()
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
    outcomes: OutcomeCounts,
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
    if ms == 0.0 {
        "0 ms".to_owned()
    } else if ms < 1.0 {
        "<1 ms".to_owned()
    } else if ms < 1000.0 {
        format!("{:.0} ms", ms.floor())
    } else {
        // Choose the unit from its displayed precision, not the raw duration.
        let tenths_seconds = (ms / 100.0).round_ties_even();
        let minutes = (ms / 60_000.0).round_ties_even();
        let tenths_hours = (hours * 10.0).round_ties_even();
        if tenths_seconds < 600.0 {
            format!("{:.1} s", tenths_seconds / 10.0)
        } else if minutes < 60.0 {
            format!("{minutes:.0} min")
        } else if tenths_hours < 480.0 {
            format!("{:.1} h", tenths_hours / 10.0)
        } else {
            format!("{:.1} d", hours / 24.0)
        }
    }
}

fn optional_duration(ms: Option<f64>) -> String {
    ms.map_or_else(|| NOT_AVAILABLE.to_owned(), duration_ms)
}

#[component]
pub(super) fn OverviewScreen(project_id: String) -> Element {
    let mut draft = use_signal(Range::default);
    let mut applied = use_signal(Range::default);
    let metrics_url = metrics_url(&project_id, &applied.read());
    let mut thresholds = use_resource(use_reactive!(|project_id| async move {
        load_thresholds(&project_id).await
    }));
    let reversed = draft.read().is_reversed();
    let thresholds_state = thresholds.read();

    rsx! {
        main { class: "overview operations-page", "data-testid": "factory-operations",
            header { class: "overview-header operations-page-header",
                div {
                    h1 { "Operations" }
                    p { "Delivery outcomes, flow, queue health, active agents, failures, verification and model usage." }
                }
                button { r#type: "button", onclick: move |_| {
                    draft.set(Range::default());
                    applied.set(Range::default());
                }, "Reset range" }
            }
            crate::goals::GoalsPanel { project_id: project_id.clone() }
            crate::daily::DailyPanel { project_id: project_id.clone() }
            form { class: "overview-range", "aria-label": "Operations date range",
                onsubmit: move |event| {
                    event.prevent_default();
                    let next = draft();
                    if !next.is_reversed() {
                        applied.set(next.clone());
                        draft.set(next);
                    }
                },
                span { class: "range-caption", "Metrics period" }
                label { r#for: "overview-from", "From" }
                input {
                    id: "overview-from", name: "from", r#type: "date", value: "{draft().from}",
                    "aria-invalid": if reversed { "true" } else { "false" },
                    aria_describedby: reversed.then_some("overview-range-error"),
                    oninput: move |event| draft.with_mut(|range| range.from = event.value()),
                }
                label { r#for: "overview-to", "To" }
                input {
                    id: "overview-to", name: "to", r#type: "date", value: "{draft().to}",
                    "aria-invalid": if reversed { "true" } else { "false" },
                    aria_describedby: reversed.then_some("overview-range-error"),
                    oninput: move |event| draft.with_mut(|range| range.to = event.value()),
                }
                crate::ui::Button { primary: true, submit: true, disabled: reversed, "Apply range" }
                if reversed { p { id: "overview-range-error", class: "error", role: "alert", "From must be on or before To." } }
            }
            div { class: "operations-live-note", role: "status", "Stage outcomes count passes, not unique cards. Select a period for delivery and model usage; queue and agent cards show current state." }
            ScopedMetrics { key: "{metrics_url}", url: metrics_url }
            crate::flow_snapshot::FlowSnapshot {}
            crate::operations::OperationsPanel { project_id: project_id.clone(), range: applied() }
            section { class: "overview-thresholds", "aria-labelledby": "overview-thresholds-title",
                h2 { id: "overview-thresholds-title", "Queue-health thresholds" }
                match &*thresholds_state {
                    None => rsx! { p { role: "status", "Loading thresholds…" } },
                    Some(Err(error)) => rsx! {
                        ErrorNotice { message: format!("Queue-health thresholds unavailable: {error}") }
                        button {
                            r#type: "button",
                            "data-testid": "retry-queue-health-thresholds",
                            onclick: move |_| thresholds.restart(),
                            "Retry queue-health thresholds"
                        }
                    },
                    Some(Ok(values)) if values.is_empty() => rsx! { p { class: "muted", "No queue-health thresholds are configured." } },
                    Some(Ok(values)) => rsx! {
                        table { class: "overview-table",
                            caption { "Configured queue-health thresholds" }
                            thead { tr {
                                th { scope: "col", "Threshold" }
                                th { scope: "col", "Seconds" }
                                th { scope: "col", "Duration" }
                            } }
                            tbody {
                                for (index, seconds) in values.iter().enumerate() {
                                    tr { key: "{index}",
                                        th { scope: "row", "Threshold {index + 1}" }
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
    let mut metrics = use_resource(use_reactive!(|url| async move {
        api::get::<MetricsResponse>(&url)
            .await
            .map(|body| body.metrics)
    }));
    let metrics_state = metrics.read();
    match &*metrics_state {
        None => rsx! { p { role: "status", "Loading delivery metrics…" } },
        Some(Err(error)) => {
            rsx! {
                ErrorNotice { message: format!("Delivery metrics unavailable: {error}") }
                button {
                    r#type: "button",
                    "data-testid": "retry-delivery-metrics",
                    onclick: move |_| metrics.restart(),
                    "Retry delivery metrics"
                }
            }
        }
        Some(Ok(metrics)) => rsx! { MetricsBody { metrics: metrics.clone() } },
    }
}

#[component]
fn MetricsBody(metrics: Metrics) -> Element {
    let lead = metrics.lead_time;
    let Some(completed) = metrics
        .throughput
        .iter()
        .try_fold(0_u64, |total, day| total.checked_add(day.count))
    else {
        return rsx! { ErrorNotice { message: "Completion totals exceed the supported range." } };
    };
    let Some(outcomes) = metrics
        .agent_coverage
        .iter()
        .try_fold(OutcomeCounts::default(), |total, stage| {
            total.checked_add(stage.outcomes)
        })
    else {
        return rsx! { ErrorNotice { message: "Outcome totals exceed the supported range." } };
    };
    let empty = completed == 0
        && metrics.wip_total == 0
        && lead.samples == 0
        && metrics.source_mix.is_empty()
        && metrics.agent_coverage.is_empty();
    if empty {
        return rsx! {
            section { class: "overview-summary overview-empty", aria_labelledby: "overview-summary-title",
                h2 { id: "overview-summary-title", class: "visually-hidden", "Delivery outcomes" }
                p { class: "muted", role: "status", "No delivery metrics were recorded for this period." }
            }
        };
    }
    let day_max = metrics
        .throughput
        .iter()
        .map(|day| day.count)
        .max()
        .unwrap_or(1)
        .max(1);
    rsx! {
        if metrics.throughput.is_empty() && metrics.lead_time.samples == 0 && metrics.agent_coverage.is_empty() {
            p { class: "muted", role: "status", "No completions, lead-time samples, or stage passes are reported for this period. Current work in progress is shown separately." }
        }
        section { class: "overview-summary", aria_labelledby: "overview-summary-title",
            h2 { id: "overview-summary-title", class: "visually-hidden", "Delivery outcomes" }
            dl { class: "metrics-tiles",
                div { dt { "Completed work items" } dd { "{completed}" } }
                div { dt { "Work in progress" } dd { "{metrics.wip_total}" } }
                div { dt { "Median lead time" } dd { class: if lead.median_ms.is_none() { "unmeasured" }, {optional_duration(lead.median_ms)} } }
                div { dt { "P90 lead time" } dd { class: if lead.p90_ms.is_none() { "unmeasured" }, {optional_duration(lead.p90_ms)} } }
            }
            p { class: "muted metrics-sample", "{metrics.days_covered} days covered · {lead.samples} lead-time samples" }
        }
        section { class: "operations-outcomes", aria_labelledby: "operations-outcomes-heading",
            h2 { id: "operations-outcomes-heading", "Stage outcomes" }
            p { class: "muted", "Outcomes are counts of stage passes, so a card that re-enters a stage can contribute again. They are not proof of customer impact." }
            dl { class: "metrics-tiles operations-outcome-tiles",
                div { dt { "Done" } dd { "{outcomes.done}" } }
                div { dt { "Canceled" } dd { "{outcomes.canceled}" } }
                div { dt { "Reworked" } dd { "{outcomes.reworked}" } }
                div { dt { "In flight" } dd { "{outcomes.in_flight}" } }
            }
            if metrics.agent_coverage.is_empty() {
                p { class: "muted", "No stage passes were recorded in this period." }
            } else {
                div { class: "operations-table-wrap",
                    table { class: "overview-table operations-stage-table",
                        caption { "Stage passes and agent-finished share" }
                        thead { tr {
                            th { scope: "col", "Stage" }
                            th { scope: "col", "Passes" }
                            th { scope: "col", "Agent-finished" }
                            th { scope: "col", "Coverage" }
                            th { scope: "col", "Done" }
                            th { scope: "col", "Canceled" }
                            th { scope: "col", "Reworked" }
                            th { scope: "col", "In flight" }
                        } }
                        tbody {
                            for stage in &metrics.agent_coverage {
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
        section { aria_labelledby: "overview-throughput-title",
            h2 { id: "overview-throughput-title", "Completed by day" }
            if completed == 0 {
                p { class: "muted", "No completions in this period." }
            } else {
                div { class: "operations-table-wrap",
                    table { class: "overview-table",
                        caption { "Completed work items per UTC day" }
                        thead { tr {
                            th { scope: "col", "Day (UTC)" }
                            th { scope: "col", "Completed" }
                            th { scope: "col", class: "visually-hidden", "Relative volume" }
                        } }
                        tbody {
                            for day in &metrics.throughput {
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
        }
        section { aria_labelledby: "overview-sources-title",
            h2 { id: "overview-sources-title", "Work item sources" }
            if metrics.source_mix.is_empty() {
                p { class: "muted", "No work item source data is available for this period." }
            } else {
                ul { class: "operations-inline-list",
                    for source in &metrics.source_mix {
                        li { key: "{source.source}", "{source.source}: {source.count}" }
                    }
                }
            }
        }
    }
}

fn coverage(by_agent: u64, passes: u64) -> String {
    if passes == 0 || by_agent > passes {
        return NOT_AVAILABLE.to_owned();
    }
    let passes_wide = u128::from(passes);
    let scaled = u128::from(by_agent) * 100;
    let whole = scaled / passes_wide;
    let twice_remainder = (scaled % passes_wide) * 2;
    let round_up =
        twice_remainder > passes_wide || (twice_remainder == passes_wide && whole % 2 != 0);
    let percent = whole + u128::from(round_up);
    match percent {
        0 if by_agent != 0 => "<1%".to_owned(),
        100 if by_agent != passes => ">99%".to_owned(),
        _ => format!("{percent}%"),
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::{NOT_AVAILABLE, coverage};

    #[test]
    fn rejects_unmeasured_or_inconsistent_counts() {
        assert_eq!(coverage(0, 0), NOT_AVAILABLE);
        assert_eq!(coverage(1, 0), NOT_AVAILABLE);
        assert_eq!(coverage(2, 1), NOT_AVAILABLE);
    }

    #[test]
    fn distinguishes_partial_from_exact_endpoints() {
        assert_eq!(coverage(0, 1), "0%");
        assert_eq!(coverage(1, 1), "100%");
        assert_eq!(coverage(1, 1000), "<1%");
        assert_eq!(coverage(999, 1000), ">99%");
        assert_eq!(coverage(1, 2), "50%");
    }

    #[test]
    fn preserves_nearest_even_ties() {
        assert_eq!(coverage(1, 8), "12%");
        assert_eq!(coverage(3, 8), "38%");
        assert_eq!(coverage(5, 8), "62%");
        assert_eq!(coverage(7, 8), "88%");
    }

    #[test]
    fn handles_maximum_counts() {
        assert_eq!(coverage(1, u64::MAX), "<1%");
        assert_eq!(coverage(u64::MAX - 1, u64::MAX), ">99%");
        assert_eq!(coverage(u64::MAX, u64::MAX), "100%");
    }

    #[test]
    fn endpoint_labels_are_exact_for_bounded_ratios() {
        for denominator in 1..=1000 {
            for numerator in 0..=denominator {
                let display = coverage(numerator, denominator);
                assert_eq!(display == "0%", numerator == 0);
                assert_eq!(display == "100%", numerator == denominator);
                assert_ne!(display, NOT_AVAILABLE);
            }
        }
    }
}

#[cfg(test)]
mod duration_tests {
    use super::*;

    #[test]
    fn distinguishes_zero_short_and_missing_measurements() {
        assert_eq!(optional_duration(None), NOT_AVAILABLE);
        assert_eq!(duration_ms(f64::NAN), NOT_AVAILABLE);
        assert_eq!(duration_ms(-1.0), NOT_AVAILABLE);
        assert_eq!(duration_ms(0.0), "0 ms");
        assert_eq!(duration_ms(0.25), "<1 ms");
        assert_eq!(duration_ms(1.0), "1 ms");
        assert_eq!(duration_ms(12.0), "12 ms");
        assert_eq!(duration_ms(999.9), "999 ms");
        assert_eq!(duration_ms(1000.0), "1.0 s");
        assert_eq!(duration_ms(60_000.0), "1 min");
    }

    #[test]
    fn promotes_rounded_unit_boundaries() {
        assert_eq!(duration_ms(59_949.0), "59.9 s");
        assert_eq!(duration_ms(59_950.0), "1 min");
        assert_eq!(duration_ms(3_569_999.0), "59 min");
        assert_eq!(duration_ms(3_570_000.0), "1.0 h");
        assert_eq!(duration_ms(172_619_999.0), "47.9 h");
        assert_eq!(duration_ms(172_620_000.0), "2.0 d");
    }
}
