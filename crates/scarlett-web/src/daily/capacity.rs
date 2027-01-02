use dioxus::prelude::*;
use scarlett_core::daily::reviews::MonthlyCapacity;

pub(super) fn monthly(rows: &[MonthlyCapacity]) -> Element {
    rsx! {
        h3 { "Monthly capacity by lane and tier" }
        table {
            thead { tr { th { "Lane" } th { "Tier" } th { "Planned merge size points" } th { "Next month size points" } } }
            tbody {
                for row in rows {
                    tr {
                        td { "{row.lane}" } td { "{row.tier}" }
                        td { {format!("{} ({})", row.planned_merges, super::Unit::Count.change_since(row.planned_merges as f64, row.previous_planned_merges as f64, "the prior month"))} }
                        td {
                            if let Some(capacity) = row.next_capacity { "{capacity}" } else { "Unknown: fewer than 10 planned merges" }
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

    fn fixture(_: ()) -> Element {
        let at = chrono::DateTime::default();
        let rows = vec![MonthlyCapacity { lane: "work".into(), tier: "base".into(), from: at, to: at, planned_merges: 5, previous_planned_merges: 3, next_capacity: Some(5) }, MonthlyCapacity { lane: "new".into(), tier: "smart".into(), from: at, to: at, planned_merges: 1, previous_planned_merges: 0, next_capacity: None }];
        rsx! { {monthly(&rows)} }
    }

    #[test]
    fn capacity_review_shows_history_and_unknown_capacity() {
        let mut dom = VirtualDom::new_with_props(fixture, ());
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains("5 (+2 since the prior month)"));
        assert!(html.contains("Unknown: fewer than 10 planned merges"));
        assert!(html.contains("smart"));
    }
}
