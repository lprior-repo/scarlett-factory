use dioxus::prelude::*;
use scarlett_core::goals::{GoalReport, GoalsReport, KeyResultReport, Metric};

use crate::{
    api::{self, PROJECTS, encode},
    shell::ErrorNotice,
};

fn metric_label(metric: Metric) -> &'static str {
    match metric {
        Metric::CardsPublishedUnaided => "Cards published without manual help",
    }
}

/// Never rounds up to a target or to 100% that was not reached.
pub(super) fn percent(value: f64) -> String {
    let mut scaled = (value * 10.0).floor();
    // The multiplication can round up at a decimal tenth boundary.
    if scaled / 10.0 > value {
        scaled -= 1.0;
    }
    let tenths = scaled / 10.0;
    format!("{tenths}%")
}

fn progress(result: &KeyResultReport) -> &'static str {
    match result.current_percent {
        None => "Waiting for the first card to start",
        Some(current) if current >= result.target_percent => "Target met",
        Some(_) => "Below target",
    }
}

#[component]
pub(super) fn GoalsPanel(project_id: String) -> Element {
    let mut goals = use_resource(use_reactive!(|project_id| async move {
        let url = format!("{PROJECTS}/{}/goals", encode(&project_id));
        api::get::<GoalsReport>(&url).await
    }));
    let state = goals.read();
    rsx! {
        section { class: "operations-goals", "data-testid": "factory-goals", aria_labelledby: "goals-title",
            h2 { id: "goals-title", "Goals" }
            match &*state {
                None => rsx! { p { role: "status", "Loading goals…" } },
                Some(Err(error)) => rsx! {
                    ErrorNotice { message: format!("Goals unavailable: {error}") }
                    button { r#type: "button", onclick: move |_| goals.restart(), "Retry goals" }
                },
                Some(Ok(report)) if report.goals.is_empty() => rsx! {
                    p { class: "muted", "No goals are set for this project." }
                },
                Some(Ok(report)) => rsx! {
                    for goal in report.goals.iter() {
                        Goal { key: "{goal.id}", goal: goal.clone() }
                    }
                },
            }
        }
    }
}

#[component]
fn Goal(goal: GoalReport) -> Element {
    let since = crate::dates::decision_time(&goal.since.to_rfc3339());
    rsx! {
        article { aria_label: "{goal.title}",
            h3 { "{goal.title}" }
            for result in goal.key_results.iter() {
                div { key: "{result.id}",
                    p { class: "muted", "{metric_label(result.metric)} · {progress(result)}" }
                    dl { class: "metrics-tiles",
                        div { dt { "Now" } dd { class: if result.current_percent.is_none() { "unmeasured" },
                            {result.current_percent.map_or_else(|| "Not measured".to_owned(), percent)}
                        } }
                        div { dt { "Target" } dd { {percent(result.target_percent)} } }
                        div { dt { "Cards started" } dd { "{result.cards.started}" } }
                        div { dt { "Published" } dd { "{result.cards.published}" } }
                        div { dt { "Without manual help" } dd { "{result.cards.unaided}" } }
                    }
                }
            }
            p { class: "muted metrics-sample",
                "Counts cards first started since {since}. Only a publish whose run has a recorded run end counts, whatever that end's outcome; a run with no recorded run end counts as a failure. A card counts as helped if someone approved, retried, moved or edited it between its first run and its publish. Chat messages are not detected."
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::percent;

    #[test]
    fn a_missed_target_is_never_rounded_into_a_met_one() {
        assert_eq!(percent(79.96), "79.9%");
        assert_eq!(percent(99.99), "99.9%");
        assert_eq!(percent(80.0), "80%");
        assert_eq!(percent(200.0 / 3.0), "66.6%");
    }

    #[test]
    fn adjacent_unmet_tenths_stay_below_the_target() {
        for tenth in 1..=1_000u32 {
            let target = f64::from(tenth) / 10.0;
            let value = target.next_down();
            assert!(value.is_finite() && value >= 0.0 && value < target);
            let expected = format!("{}%", f64::from(tenth - 1) / 10.0);
            assert_eq!(percent(value), expected, "target {target}, value {value}");
        }
    }

    #[test]
    fn goal_percent_preserves_exact_target_and_unmet_boundary() {
        let target = 59.2_f64;
        assert_eq!(percent(target), "59.2%");
        assert_eq!(percent(target.next_down()), "59.1%");
    }

    #[test]
    fn count_derived_percent_does_not_round_up_at_tenth_boundary() {
        let cards = scarlett_core::goals::CardPublishes {
            started: 281_474_976_710_674,
            published: 166_633_186_212_719,
            unaided: 166_633_186_212_719,
        };
        assert_eq!(cards.unaided_percent(), Some(59.2_f64.next_down()));
        assert_eq!(
            cards.unaided_percent().map(percent),
            Some("59.1%".to_owned())
        );
    }
}
