use dioxus::prelude::*;
use scarlett_core::daily::reviews::MonthlyDistribution;
use std::collections::BTreeMap;

fn share(counts: &BTreeMap<String, i64>, key: &str) -> Option<f64> {
    let total: i64 = counts.values().sum();
    (total > 0).then(|| 100.0 * *counts.get(key).unwrap_or(&0) as f64 / total as f64)
}

fn comparison(current: Option<f64>, previous: Option<f64>) -> String {
    match (current, previous) {
        (None, _) => "Not measured".into(),
        (Some(now), None) => format!("{}; no prior measurement", crate::goals::percent(now)),
        (Some(now), Some(before)) => format!("{} ({:+.1} points)", crate::goals::percent(now), now - before),
    }
}

pub(super) fn monthly(items: &[MonthlyDistribution]) -> Element {
    rsx! {
        h3 { "Monthly flow and plan distribution" }
        table { aria_label: "Monthly distribution by goal",
            thead { tr { th { "Goal" } th { "Flow mix and targets" } th { "Plan mix and change" } } }
            tbody {
                for item in items {
                    tr { key: "{item.objective_id}",
                        th { scope: "row", "{item.title}" }
                        td {
                            for (name, target) in [("feature", item.targets.feature_percent), ("defect", item.targets.defect_percent), ("risk", item.targets.risk_percent), ("debt", item.targets.debt_percent)] {
                                p { "{name}: " {share(&item.flow_counts, name).map_or_else(|| "Not measured".to_owned(), crate::goals::percent)} "; target {target}%" }
                            }
                        }
                        td {
                            for name in ["planned", "unplanned"] {
                                p { "{name}: {comparison(share(&item.plan_counts, name), share(&item.previous_plan_counts, name))}" }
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
    use scarlett_core::goals::PlanningTargets;
    fn fixture(_: ()) -> Element {
        let date = chrono::DateTime::<chrono::Utc>::default();
        let items = vec![MonthlyDistribution {
            objective_id: "g".into(), title: "Delivery".into(), from: date, to: date,
            targets: PlanningTargets { cycle: scarlett_core::goals::PlanningCycle::Monthly, planned_share_min_percent: 70, planned_share_max_percent: 85, feature_percent: 45, defect_percent: 25, risk_percent: 10, debt_percent: 20 },
            flow_counts: [("feature".into(), 3), ("defect".into(), 1)].into(),
            plan_counts: [("planned".into(), 3), ("unplanned".into(), 1)].into(),
            previous_plan_counts: [("planned".into(), 1), ("unplanned".into(), 1)].into(),
        }];
        rsx! { {monthly(&items)} }
    }
    #[test]
    fn monthly_distribution_renders_goal_targets_and_plan_change() {
        let mut dom = VirtualDom::new_with_props(fixture, ());
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert_eq!(html.matches("scope=\"row\"").count(), 1);
        assert!(html.contains("feature: 75%; target 45%"));
        assert!(html.contains("planned: 75% (+25.0 points)"));
        assert!(html.contains("unplanned: 25% (-25.0 points)"));
    }
}
