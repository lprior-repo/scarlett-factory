use dioxus::prelude::*;
mod assessment;
mod candidates;
mod roadmap;
mod laboratory;
use assessment::OwnerAssessment;
use scarlett_core::goals::{GoalReport, GoalsReport, KeyResultReport, Metric, NonRegression};

use crate::{
    api::{self, PROJECTS, encode},
    shell::ErrorNotice,
};

pub(super) fn metric_label(metric: Metric) -> &'static str {
    match metric {
        Metric::CardsPublishedUnaided => "Cards published without manual help",
        Metric::RunSuccess => "Successful finished runs",
        Metric::HumanJudgment => "Owner judgment",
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
        None => "Waiting for measurements",
        Some(current) if result.direction == Some(scarlett_core::goals::GoalDirection::Decrease) => {
            if result.target_percent.is_some_and(|target| current <= target) { "Target met" } else { "Above target" }
        }
        Some(current) if result.target_percent.is_some_and(|target| current >= target) => "Target met",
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
            roadmap::RoadmapPanel { key: "roadmap:{project_id}", project_id: project_id.clone(), refresh_goals: move |_| goals.restart() }
            laboratory::Laboratory { key: "laboratory:{project_id}", project_id: project_id.clone() }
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
                        Goal { key: "{project_id}:{goal.id}", goal: goal.clone(), project_id: project_id.clone(), refresh: move |_| goals.restart() }
                    }
                },
            }
        }
    }
}

#[component]
fn Goal(goal: GoalReport, project_id: String, refresh: EventHandler<()>) -> Element {
    let since = crate::dates::decision_time(&goal.since.to_rfc3339());
    let cycle = goal.planning.map_or("", |targets| targets.cycle.label());
    let domain = goal.domain.to_string();
    rsx! {
        article { aria_label: "{goal.title}",
            h3 { "{goal.title}" }
            p { "Goal ID: {goal.id}" }
            if let Some(owner) = &goal.owner { p { "Owner: {owner}" } }
            if goal.uncertain {
                p { "Uncertain goal" }
            }
            if let Some(policy) = goal.loop_preset {
                details {
                    summary { "Inherited loop settings · {domain}" }
                    p { {scarlett_core::goals::preset::LoopPreset::example(goal.domain)} }
                    p { "Gates: {policy.gates()}" }
                    p { "Variants: {policy.variant_label()}" }
                    p { "Review: {policy.reviewers()}" }
                    p { "Starting route: {policy.starting_route()}" }
                }
            }
            if let Some(quality) = &goal.rust_quality {
                details {
                    summary { "Rust quality targets · {domain}" }
                    ul {
                        for result in &quality.key_results {
                            li { key: "{result.metric}", strong { "{result.metric}: " } "{result.target}" }
                        }
                    }
                }
            }
            if let Some(targets) = goal.planning {
                p { "{domain} · {cycle} planning · {targets.planned_share_min_percent}–{targets.planned_share_max_percent}% planned" }
                p { "Target mix: {targets.feature_percent}% features, {targets.defect_percent}% defects, {targets.risk_percent}% risk, {targets.debt_percent}% debt" }
            }
            if let Some(inputs) = &goal.planning_inputs {
                p { "Strategy: {inputs.strategy}" }
                p { "Budget (micro USD): agents {inputs.budget.agent_micro_usd}, hosting {inputs.budget.hosting_micro_usd}, inference {inputs.budget.inference_micro_usd}" }
            }
            if let Some(plan) = &goal.candidate_plan {
                {candidates::selection(plan, &project_id)}
            }
            if let Some(outcome) = &goal.business_outcome {
                p { "Customer: " {outcome.customer.label()} " · Employee: " {outcome.employee.label()} " · Business: " {outcome.business.label()} }
            }
            if let Some(review) = &goal.improvement {
                p { strong { "Improvement objective" } " · Targets {metric_label(review.loop_metric)}" }
                p {
                    "Counterweight: {metric_label(review.counterweight)} must stay at or above {percent(review.baseline_percent)}. "
                    {match review.non_regression {
                        NonRegression::Unmeasured => "Not measured yet",
                        NonRegression::Maintained => "Baseline maintained",
                        NonRegression::Regressed => "Below baseline",
                    }}
                }
            }
            for result in goal.key_results.iter() {
                div { key: "{result.id}",
                    if let Some(spec) = &result.executable_spec {
                        p { "Check: {spec.package} / {spec.target}" }
                    }
                    if result.metric == Metric::HumanJudgment {
                        OwnerAssessment { project_id: project_id.clone(), objective_id: goal.id.clone(), result: result.clone(), refresh }
                    } else {
                    p { class: "muted", "{metric_label(result.metric)} · {progress(result)}" }
                    if result.project_wide { p { "Project-wide measurement" } }
                    if let Some(parent) = &result.leads_to {
                        p { class: "muted", "Leading indicator for {parent}" }
                    }
                    dl { class: "metrics-tiles",
                        div { dt { "Now" } dd { class: if result.current_percent.is_none() { "unmeasured" },
                            {result.current_percent.map_or_else(|| "Not measured".to_owned(), percent)}
                        } }
                        if let Some(target) = result.target_percent {
                            div { dt { "Target" } dd { {percent(target)} } }
                        }
                        if let Some(cards) = result.cards {
                            div { dt { "Cards started" } dd { "{cards.started}" } }
                            div { dt { "Published" } dd { "{cards.published}" } }
                            div { dt { "Without manual help" } dd { "{cards.unaided}" } }
                        }
                        if let Some(runs) = result.runs {
                            div { dt { "Finished runs" } dd { "{runs.finished}" } }
                            div { dt { "Successful runs" } dd { "{runs.successful}" } }
                        }
                    }
                    }
                }
            }
            if goal.key_results.iter().any(|result| result.cards.is_some()) {
                p { class: "muted metrics-sample",
                    "Counts cards first started since {since}. Only a publish whose run has a recorded run end counts, whatever that end's outcome; a run with no recorded run end counts as a failure. A card counts as helped if someone approved, retried, moved or edited it between its first run and its publish. Chat messages are not detected."
                }
            }
            if goal.key_results.iter().any(|result| result.runs.is_some()) {
                p { class: "muted metrics-sample", "Run success is the share of all runs with a recorded end since {since} that completed successfully." }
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
