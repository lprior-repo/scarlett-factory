use dioxus::prelude::*;
use scarlett_core::controller_action::QualityReport;

#[component]
pub(super) fn Quality(report: QualityReport) -> Element {
    rsx! {
        if !report.priority.is_empty() {
            h3 { "Dispatch priority" }
            for lane in &report.priority {
                p { {lane.class.label()} ": {lane.claims} claims, {lane.preemptions} preemptions, {lane.wait_ms} ms average wait." }
            }
        }
        if !report.actions.is_empty() {
            h3 { "Failure responses" }
            for row in &report.actions {
                article {
                    strong { "{row.work_item_id} · {row.cause}" }
                    p { {row.action.instruction()} }
                    if row.terminal { span { "Automatic retries stopped. " } }
                    if let Some(clause) = &row.clause { span { "Clause {clause}. " } }
                    if let Some(cost) = row.cost_usd { span { "Run cost: {cost:.4} USD. " } }
                    if let Some(ms) = row.first_signal_ms { span { "First check: {ms} ms. " } }
                    small { "Run {row.run_id}" }
                }
            }
        }
        for cause in &report.repeated_interventions {
            p { "Repeated owner requests for {cause} this week. Propose a deterministic rule." }
        }
        if !report.evidence.is_empty() {
            h3 { "Clause evidence" }
            for reading in &report.evidence {
                p {
                    "{reading.task} · {reading.clause}: "
                    if let Some(level) = reading.level { "{level}" } else { "unverified" }
                }
            }
        }
    }
}
