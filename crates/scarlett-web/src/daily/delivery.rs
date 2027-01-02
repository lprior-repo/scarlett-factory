use super::Unit;
use dioxus::prelude::*;
use scarlett_core::daily::{merge_flow::MergeFlow, reviews::ConstraintReview};

fn measured(value: Option<f64>, unit: Unit) -> String {
    value.map_or_else(|| "Not measured".into(), |value| unit.show(value))
}

pub(super) fn summary(flow: &MergeFlow, constraint: Option<&ConstraintReview>) -> Element {
    rsx! {
        h3 { "Delivery at merge" }
        dl { class: "metrics-tiles",
            div { dt { "Merged" } dd { "{flow.merged}" } }
            div { dt { "Median flow time" } dd { {measured(flow.median_ms, Unit::Duration)} } }
            div { dt { "Flow time p85" } dd { {measured(flow.p85_ms, Unit::Duration)} } }
            div { dt { "Median request to merge" } dd { {measured(flow.lead_median_ms, Unit::Duration)} } }
            div { dt { "Flow efficiency" } dd { {measured(flow.efficiency_percent, Unit::Percent)} } }
            div { dt { "Escaped defects (14 days)" } dd { "{flow.escaped_defects}" } }
        }
        p { class: "muted", "{flow.timed_merges} of {flow.merged} merges timed from contract. Planned merges in the last 31 days: {flow.planned_merges_last_31_days}." }
        if !flow.velocity.is_empty() {
            h4 { "Velocity by type" }
            ul { for row in &flow.velocity { li { key: "{row.class}", "{row.class}: {row.count}" } } }
        }
        if !flow.stations.is_empty() {
            table {
                caption { "Station load at cutoff and total wait for the day" }
                thead { tr { th { "Lane" } th { "Station" } th { "Load" } th { "Wait" } th { "Weekly focus" } } }
                tbody {
                    for row in &flow.stations {
                        tr { key: "{row.lane}/{row.phase}",
                            td { "{row.lane}" } td { "{row.phase}" } td { "{row.load}" }
                            td { {Unit::Duration.show(row.wait_ms as f64)} }
                            td { if constraint.is_some_and(|c| c.board == row.lane && c.phase == row.phase) { strong { "Constraint" } } }
                        }
                    }
                }
            }
        } else {
            p { class: "muted", "No recorded station load or wait." }
        }
        if !flow.escalation_by_tier.is_empty() {
            h4 { "Escalation by starting tier" }
            ul {
                for row in &flow.escalation_by_tier {
                    li { key: "{row.tier}", "{row.tier}: {row.escalated} of {row.finished} "
                        if row.finished > 0 { {format!("({})", Unit::Percent.show(100.0 * row.escalated as f64 / row.finished as f64))} }
                    }
                }
            }
        }
        {milestones(flow)}
    }
}

fn milestones(flow: &MergeFlow) -> Element {
    rsx! {
        if !flow.milestones.is_empty() {
            details {
                summary { "Station timestamps (up to 100 recent items)" }
                for item in &flow.milestones {
                    details { key: "{item.lane}/{item.item}",
                        summary { "{item.lane} / {item.item}" }
                        dl {
                            for (station, time) in [("Planned", item.planned), ("Contract", item.contract),
                                ("Implementation started", item.implementation), ("Gate passed", item.gate),
                                ("Review approved", item.review), ("Merged", item.merged), ("Outcome checked", item.outcome)] {
                                div { key: "{station}", dt { "{station}" }
                                    dd { if let Some(at) = time { time { datetime: at.to_rfc3339(), "{at}" } } else { "Not recorded" } }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scarlett_core::daily::merge_flow::{Escalation, StationPressure};

    fn fixture(_: ()) -> Element {
        let flow = MergeFlow {
            merged: 2, timed_merges: 1, p85_ms: Some(5_400_000.0),
            stations: vec![StationPressure { lane: "product".into(), phase: "review".into(), load: 3, wait_ms: 720_000 }],
            escalation_by_tier: vec![Escalation { tier: "cheap".into(), finished: 2, escalated: 1 }],
            ..MergeFlow::default()
        };
        summary(&flow, None)
    }

    #[test]
    fn partial_timing_coverage_does_not_hide_the_queue_or_invent_lead_time() {
        let mut dom = VirtualDom::new_with_props(fixture, ());
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains("1h 30m") && html.contains("1 of 2 merges timed"));
        assert!(html.contains("Not measured") && html.contains("12m"));
        assert!(html.contains("product") && html.contains("review") && html.contains("cheap: 1 of 2"));
    }
}
