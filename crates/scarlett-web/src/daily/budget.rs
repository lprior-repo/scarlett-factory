use dioxus::prelude::*;
use scarlett_core::daily::reviews::MonthlyBudget;

pub(super) fn monthly(rows: &[MonthlyBudget]) -> Element {
    rsx! {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(_: ()) -> Element {
        let now = chrono::DateTime::default();
        let rows = vec![MonthlyBudget { id: "one".into(), goal_id: Some("delivery".into()), tier: "mid".into(), unit: "microUsd".into(), from: now, to: now, plan: Some(500), actual: Some(375) }, MonthlyBudget { id: "two".into(), goal_id: None, tier: "smart".into(), unit: "calls".into(), from: now, to: now, plan: None, actual: None }];
        rsx! { {monthly(&rows)} }
    }

    #[test]
    fn monthly_budget_shows_plan_actual_and_unknown_history() {
        let mut dom = VirtualDom::new_with_props(fixture, ());
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains("500"));
        assert!(html.contains("375"));
        assert_eq!(html.matches("Unknown").count(), 2);
    }
}
