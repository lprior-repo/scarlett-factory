use dioxus::prelude::*;
use scarlett_core::daily::Measure;
use scarlett_core::daily::reviews::{ConstraintReview, MonthlyGoals};

use super::Unit;
use crate::goals::{metric_label, percent};

pub(super) fn weekly_feedback(feedback: &[scarlett_core::daily::reviews::WeeklyFeedback]) -> Element {
    rsx! {
        h3 { "Weekly review: owner judgment" }
        ul {
            for item in feedback {
                li {
                    "{item.objective_id} / {item.key_result_id}: {item.assessment.judgment.label()} · {item.assessment.assessor} · {crate::dates::decision_time(&item.assessment.assessed_at.to_rfc3339())}"
                }
            }
        }
    }
}

pub(super) fn constraint(review: &ConstraintReview) -> Element {
    rsx! {
        h4 { "Constraint of the week: {review.board} / {review.phase}" }
        ol { aria_label: "Waiting in the last four completed weeks, latest first",
            for week in &review.weeks {
                li { key: "{week.from}",
                    "{week.from} to {week.to}: "
                    if let Some(wait) = week.wait_ms {
                        "{Unit::Duration.show(wait as f64)}"
                        if week.excluded_cards > 0 { " recorded; some waiting was excluded" }
                    } else { "Waiting could not be measured" }
                }
            }
        }
        p { strong { "Proposed fix: " } "{review.proposed_fix}" }
    }
}

pub(super) fn monthly_goals(report: &MonthlyGoals) -> Element {
    rsx! {
        h3 { "Monthly review: goal progress" }
        p { class: "muted",
            "{report.from} to {report.to}. Numeric progress is measured from each goal’s start."
        }
        p { "Improvement allocation: {report.improvement_started} of {report.total_started} started cards · target {report.improvement_share_percent}%" }
        table { aria_label: "Monthly key results by goal",
            thead { tr { th { "Goal" } th { "Key results" } th { "Merged" } th { "Work mix" } th { "Flow time P50" } th { "Spend" } } }
            tbody {
                for goal in &report.goals {
                    tr { key: "{goal.id}",
                        th { scope: "row", "{goal.title}" }
                        td {
                            ul {
                                for result in &goal.key_results {
                                    li { key: "{result.id}",
                                        if let Some(assessment) = &result.assessment {
                                            "{metric_label(result.metric)} ({result.id}): {assessment.judgment.label()} · {assessment.assessor} · {crate::dates::decision_time(&assessment.assessed_at.to_rfc3339())}"
                                            if let Some(previous) = &result.previous_assessment {
                                                " · Prior review: {previous.judgment.label()}"
                                            } else {
                                                " · No prior assessment"
                                            }
                                        } else if let Some(target) = result.target_percent {
                                            "{metric_label(result.metric)} ({result.id}): {progress(result.progress_percent)} · target {percent(target)}"
                                        } else {
                                            "{metric_label(result.metric)} ({result.id}): Not assessed"
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(flow) = &goal.flow {
                            super::GoalFlowCells { flow: flow.clone(), comparison: "the prior monthly review" }
                        } else {
                            td { colspan: "4", "Delivery not measured" }
                        }
                    }
                }
            }
        }
    }
}

fn progress(measure: Measure) -> String {
    let Some(current) = measure.value else {
        return "Not measured".to_owned();
    };
    let change = measure.previous.map_or_else(
        || "no prior measurement".to_owned(),
        |previous| Unit::Percent.change_since(current, previous, "the prior monthly review"),
    );
    format!("{} ({change})", percent(current))
}

#[cfg(test)]
mod tests;
