use dioxus::prelude::*;
use scarlett_core::daily::reviews::{MonthlyBudget, MonthlyOutcomeCost};

use super::Unit;

pub(super) fn monthly(budgets: &[MonthlyBudget], costs: &[MonthlyOutcomeCost]) -> Element {
    rsx! {
        if let Some(period) = budgets.first() {
            h3 { "Monthly budget actual against plan" }
            p { "{period.from.date_naive()} through {period.to.date_naive()} (exclusive, UTC)" }
            table {
                thead { tr { th { "Goal" } th { "Tier" } th { "Unit" } th { "Plan" } th { "Actual" } } }
                tbody {
                    for row in budgets {
                        tr { key: "{row.id}",
                            th { scope: "row", {row.goal_id.as_deref().map_or("Project", |goal| goal)} }
                            td { "{row.tier}" }
                            td { "{row.unit}" }
                            td { "{amount(row.plan)}" }
                            td { "{amount(row.actual)}" }
                        }
                    }
                }
            }
        }
        h3 { "Monthly cost per outcome point" }
        if costs.is_empty() {
            p { "No accepted, goal-linked integrations in the last two completed months." }
        } else {
            table {
                thead { tr { th { "Goal" } th { "Key result" } th { "Prior month" } th { "Latest month" } th { "Change" } } }
                tbody {
                    for row in costs {
                        tr { key: "{row.objective_id}/{row.key_result_id}",
                            th { scope: "row", "{row.objective_id}" }
                            td { "{row.key_result_id}" }
                            td { "{money(row.usd_per_point.previous)}" }
                            td { "{money(row.usd_per_point.value)}" }
                            td {
                                if let Some((previous, current)) = row.usd_per_point.previous.zip(row.usd_per_point.value) {
                                    {Unit::Dollars.change_since(current, previous, "the prior month")}
                                } else { "Unknown" }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn amount(value: Option<i64>) -> String {
    value.map_or_else(|| "Unknown".to_owned(), |value| value.to_string())
}

fn money(value: Option<f64>) -> String {
    value.map_or_else(|| "Unknown".to_owned(), |value| Unit::Dollars.show(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use scarlett_core::daily::Measure;

    fn fixture(_: ()) -> Element {
        let now = chrono::DateTime::default();
        let budgets = [MonthlyBudget {
            id: "one".into(), goal_id: Some("delivery".into()), tier: "mid".into(),
            unit: "microUsd".into(), from: now, to: now, plan: None, actual: Some(375),
        }];
        let costs = [MonthlyOutcomeCost {
            objective_id: "delivery".into(), key_result_id: "accuracy".into(), from: now, to: now,
            usd_per_point: Measure::of(&[Some(2.0), Some(5.0)]),
        }];
        rsx! { {monthly(&budgets, &costs)} }
    }

    #[test]
    fn monthly_budget_shows_unknown_plan_and_outcome_cost_change() {
        let mut dom = VirtualDom::new_with_props(fixture, ());
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        for expected in ["Unknown", "375", "accuracy", "$2.00", "$5.00", "$3.00"] {
            assert!(html.contains(expected), "missing {expected}: {html}");
        }
    }
}
