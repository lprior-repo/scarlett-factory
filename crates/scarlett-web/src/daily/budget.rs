use dioxus::prelude::*;
use scarlett_core::daily::reviews::{MonthlyBudget, MonthlyOutcomeCost};

pub(super) fn monthly(rows: &[MonthlyBudget], outcomes: &[MonthlyOutcomeCost]) -> Element {
    rsx! {
        if !rows.is_empty() {
            h3 { "Monthly budget actual against plan" }
            table {
                thead { tr { th { "Goal" } th { "Tier" } th { "Unit" } th { "Plan" } th { "Actual" } } }
                tbody {
                    for row in rows {
                        tr { key: "{row.id}",
                            td { "{row.goal_id.as_deref().unwrap_or(\"Project\")}" }
                            td { "{row.tier}" } td { "{row.unit}" }
                            td { "{row.plan.map_or_else(|| \"Unknown\".to_owned(), |value| value.to_string())}" }
                            td { "{row.actual.map_or_else(|| \"Unknown\".to_owned(), |value| value.to_string())}" }
                        }
                    }
                }
            }
        }
        if !outcomes.is_empty() {
            h3 { "Monthly outcome cost" }
            table {
                thead {
                    tr {
                        th { "Objective" } th { "Key result" }
                        th { "From (UTC)" } th { "To (UTC)" }
                        th { "USD per outcome point" } th { "Previous USD per outcome point" }
                    }
                }
                tbody {
                    for row in outcomes {
                        tr { key: "{row.objective_id}:{row.key_result_id}:{row.from}:{row.to}",
                            td { "{row.objective_id}" } td { "{row.key_result_id}" }
                            td { "{row.from}" } td { "{row.to}" }
                            td { {cost_label(row.usd_per_point.value)} }
                            td { {cost_label(row.usd_per_point.previous)} }
                        }
                    }
                }
            }
        }
    }
}

fn cost_label(value: Option<f64>) -> String {
    value.map_or_else(
        || "Unknown".to_owned(),
        |value| super::Unit::Dollars.show(value),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use scarlett_core::daily::Measure;

    fn fixture(_: ()) -> Element {
        let now = chrono::DateTime::default();
        let rows = vec![
            MonthlyBudget {
                id: "one".into(),
                goal_id: Some("delivery".into()),
                tier: "mid".into(),
                unit: "microUsd".into(),
                from: now,
                to: now,
                plan: Some(500),
                actual: Some(375),
            },
            MonthlyBudget {
                id: "two".into(),
                goal_id: None,
                tier: "smart".into(),
                unit: "calls".into(),
                from: now,
                to: now,
                plan: None,
                actual: None,
            },
        ];
        rsx! { {monthly(&rows, &[])} }
    }

    #[test]
    fn monthly_budget_shows_plan_actual_and_unknown_history() {
        let mut dom = VirtualDom::new_with_props(fixture, ());
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains("500"));
        assert!(html.contains("375"));
        assert_eq!(html.matches("Unknown").count(), 2);
        assert!(!html.contains("Monthly outcome cost"));
    }

    fn outcome_only(_: ()) -> Element {
        let now = chrono::DateTime::default();
        let rows = [
            MonthlyOutcomeCost {
                objective_id: "delivery".into(),
                key_result_id: "zero-current".into(),
                from: now,
                to: now,
                usd_per_point: Measure::of(&[Some(0.000829), Some(0.0)]),
            },
            MonthlyOutcomeCost {
                objective_id: "quality".into(),
                key_result_id: "missing-current".into(),
                from: now,
                to: now,
                usd_per_point: Measure::of(&[Some(2.5), None]),
            },
        ];
        rsx! { {monthly(&[], &rows)} }
    }

    #[test]
    fn monthly_outcome_cost_shows_zero_and_unknown_without_empty_budget_table() {
        let mut dom = VirtualDom::new_with_props(outcome_only, ());
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains("Monthly outcome cost"));
        assert!(html.contains("Previous USD per outcome point"));
        assert!(html.contains("zero-current"));
        assert!(html.contains("missing-current"));
        assert!(html.contains(">$0.00</td>"));
        assert!(html.contains(">$0.0008</td>"));
        assert!(html.contains(">$2.50</td>"));
        assert!(html.contains(">Unknown</td>"));
        assert!(!html.contains("Monthly budget actual against plan"));
    }
}
