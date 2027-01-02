use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use scarlett_core::daily::reviews::{GoalProgress, KeyResultProgress, MonthlyGoals};
use scarlett_core::daily::{Measure, due};
use scarlett_core::goals::{GoalReport, GoalsFile, KeyResultReport};
use sqlx::PgPool;

use crate::goals::{self, GoalReadError};

pub(super) async fn weekly_improvements(
    pool: &PgPool,
    file: Option<&GoalsFile>,
    org_id: &str,
    project_id: &str,
    cutoff: DateTime<Utc>,
    decision_cutoff: DateTime<Utc>,
) -> Result<Vec<scarlett_core::daily::reviews::WeeklyImprovement>, GoalReadError> {
    use scarlett_core::daily::reviews::{ImprovementDecision, WeeklyImprovement};
    let Some(file) = file else { return Ok(Vec::new()) };
    let report = goals::measure(pool, file, org_id, project_id, Some(cutoff)).await?;
    let rows = sqlx::query_as::<_, (String, DateTime<Utc>, String, DateTime<Utc>, Option<String>, Option<DateTime<Utc>>, Option<f64>)>(
        "SELECT DISTINCT ON (objective_id, objective_since) objective_id, objective_since, decision, decided_at, metric, baseline_from, baseline_percent FROM public.factory_improvement_decisions WHERE org_id=$1 AND project_id=$2 AND decided_at < $3 ORDER BY objective_id, objective_since, decided_at DESC, id DESC LIMIT 25",
    ).bind(org_id).bind(project_id).bind(decision_cutoff).fetch_all(pool).await?;
    let mut reviews = Vec::new();
    for goal in report.goals {
        if goal.since >= cutoff { continue; }
        let Some(improvement) = goal.improvement else { continue };
        let Some(target) = goal.key_results.iter().find(|result| result.metric == improvement.loop_metric) else { continue };
        let counterweight = goal.key_results.iter().find(|result| result.metric == improvement.counterweight);
        let row = rows.iter().find(|(id, since, ..)| *id == goal.id && *since == goal.since);
        let decision = row.and_then(|(_, _, value, ..)| match value.as_str() {
                "keep" => Some(ImprovementDecision::Keep),
                "change" => Some(ImprovementDecision::Change),
                "roll_back" => Some(ImprovementDecision::RollBack),
                _ => None,
            });
        let trial = if let Some((_, _, _, at, Some(metric), Some(from), baseline)) = row {
            let expected = match improvement.loop_metric {
                scarlett_core::goals::Metric::RunSuccess => "run_success",
                scarlett_core::goals::Metric::CardsPublishedUnaided => "cards_published_unaided",
                scarlett_core::goals::Metric::HumanJudgment => "human_judgment",
            };
            let end = *at + (*at - *from);
            let superseded = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM public.factory_improvement_decisions WHERE org_id=$1 AND project_id=$2 AND objective_id=$3 AND objective_since=$4 AND decided_at > $5 AND decided_at < $6)",
            ).bind(org_id).bind(project_id).bind(&goal.id).bind(goal.since).bind(at).bind(end).fetch_one(pool).await?;
            if metric == expected && *from < *at && end <= decision_cutoff && !superseded {
                let after = goals::improvement_decisions::metric_percent(pool, org_id, project_id, &goal.id, improvement.loop_metric, *at, end).await?;
                Some(scarlett_core::daily::reviews::ImprovementTrial {
                    baseline_percent: *baseline, trial_percent: after,
                    improved: baseline.zip(after).map(|(before, after)| match target.direction {
                        Some(scarlett_core::goals::GoalDirection::Decrease) => after < before,
                        _ => after > before,
                    }),
                })
            } else { None }
        } else { None };
        reviews.push(WeeklyImprovement {
            objective_id: goal.id, title: goal.title, target_metric: improvement.loop_metric,
            target_percent: target.target_percent, result_percent: target.current_percent,
            counterweight: improvement.counterweight,
            counterweight_percent: counterweight.and_then(|result| result.current_percent),
            counterweight_floor_percent: improvement.baseline_percent, decision, trial,
        });
    }
    Ok(reviews)
}

pub(super) async fn weekly_feedback<Z: TimeZone>(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    date: NaiveDate,
    zone: &Z,
) -> Result<Vec<scarlett_core::daily::reviews::WeeklyFeedback>, GoalReadError> {
    let monday = scarlett_core::daily::before(date, u64::from(date.weekday().num_days_from_monday()));
    let from = due(scarlett_core::daily::before(monday, 7), zone);
    let to = due(monday, zone);
    let rows = sqlx::query_as::<_, (String, String, String, String, DateTime<Utc>)>(
        "SELECT objective_id, key_result_id, verdict, assessor, assessed_at FROM ( \
         SELECT DISTINCT ON (objective_id, key_result_id) objective_id, key_result_id, verdict, assessor, assessed_at \
         FROM public.factory_goal_assessment_history WHERE org_id=$1 AND project_id=$2 \
         AND assessed_at >= $3 AND assessed_at < $4 \
         ORDER BY objective_id, key_result_id, assessed_at DESC, id DESC \
         ) AS latest ORDER BY objective_id, key_result_id LIMIT 25",
    )
    .bind(org_id).bind(project_id).bind(from).bind(to).fetch_all(pool).await?;
    rows.into_iter().map(|(objective_id, key_result_id, verdict, assessor, assessed_at)| {
        let judgment = match verdict.as_str() {
            "meets_expectation" => scarlett_core::goals::Judgment::MeetsExpectation,
            "needs_work" => scarlett_core::goals::Judgment::NeedsWork,
            _ => return Err(GoalReadError::InvalidAssessment),
        };
        Ok(scarlett_core::daily::reviews::WeeklyFeedback {
            objective_id, key_result_id,
            assessment: scarlett_core::goals::Assessment { judgment, assessor, assessed_at },
        })
    }).collect()
}

pub(super) async fn monthly_goals<Z: TimeZone>(
    pool: &PgPool,
    file: Option<&GoalsFile>,
    org_id: &str,
    project_id: &str,
    date: NaiveDate,
    zone: &Z,
) -> Result<Option<MonthlyGoals>, GoalReadError> {
    let Some(file) = file else {
        return Ok(None);
    };
    let (from, to) = monthly_bounds(date, zone).ok_or(GoalReadError::InvalidReportingPeriod)?;
    if !file.for_project(project_id).any(|goal| goal.since < to) {
        return Ok(None);
    }
    let current = goals::measure(pool, file, org_id, project_id, Some(to)).await?;
    let previous = goals::measure(pool, file, org_id, project_id, Some(from)).await?;
    let prior_date = date.with_day(1).and_then(|d| d.checked_sub_months(chrono::Months::new(2)))
        .ok_or(GoalReadError::InvalidReportingPeriod)?;
    let ids: Vec<_> = current.goals.iter().filter(|goal| goal.since < to).map(|goal| goal.id.as_str()).collect();
    let mut delivery = super::goal_flow::report(pool, org_id, project_id, due(prior_date, zone), from, to, &ids).await?;
    let goals: Vec<_> = current
        .goals
        .into_iter()
        .filter(|goal| goal.since < to)
        .filter_map(|goal| {
            let earlier = previous
                .goals
                .iter()
                .find(|old| old.id == goal.id && old.since < from);
            let flow = delivery.remove(&goal.id);
            goal_progress(goal, earlier, flow)
        })
        .collect();
    let (total, improvement): (i64, i64) = sqlx::query_as("SELECT count(DISTINCT e.work_item_id), count(DISTINCT e.work_item_id) FILTER (WHERE b.metadata->>'flowItem' = 'improvement') FROM scarlett.event e LEFT JOIN public.factory_board_items b ON b.id::text=e.work_item_id AND b.org_id=e.org_id AND b.factory_project_id=e.factory_project_id WHERE e.org_id=$1 AND e.factory_project_id=$2 AND e.kind='run_start' AND e.work_item_id IS NOT NULL AND e.at >= $3 AND e.at < $4")
        .bind(org_id).bind(project_id).bind(from).bind(to).fetch_one(pool).await?;
    let total_started = u64::try_from(total).map_err(|_| GoalReadError::Count)?;
    let improvement_started = u64::try_from(improvement).map_err(|_| GoalReadError::Count)?;
    Ok((!goals.is_empty()).then_some(MonthlyGoals { from, to, goals, improvement_share_percent: file.improvement_share_percent, improvement_started, total_started }))
}

pub(super) fn monthly_bounds<Z: TimeZone>(
    date: NaiveDate,
    zone: &Z,
) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let to = date.with_day(1)?;
    let from = to.pred_opt()?.with_day(1)?;
    Some((due(from, zone), due(to, zone)))
}

fn goal_progress(goal: GoalReport, previous: Option<&GoalReport>, flow: Option<scarlett_core::daily::GoalFlow>) -> Option<GoalProgress> {
    let key_results: Vec<_> = goal
        .key_results
        .into_iter()
        .filter_map(|result| {
            let old =
                previous.and_then(|goal| goal.key_results.iter().find(|old| old.id == result.id));
            key_result_progress(result, old)
        })
        .collect();
    (!key_results.is_empty()).then_some(GoalProgress {
        id: goal.id,
        title: goal.title,
        key_results,
        flow,
    })
}

fn key_result_progress(
    result: KeyResultReport,
    previous: Option<&KeyResultReport>,
) -> Option<KeyResultProgress> {
    Some(KeyResultProgress {
        id: result.id,
        metric: result.metric,
        target_percent: result.target_percent,
        progress_percent: Measure::of(&[
            previous.and_then(|old| old.current_percent),
            result.current_percent,
        ]),
        assessment: result.assessment,
        previous_assessment: previous.and_then(|old| old.assessment.clone()),
        cards: result.cards,
        previous_cards: previous.and_then(|old| old.cards),
        runs: result.runs,
        previous_runs: previous.and_then(|old| old.runs),
    })
}

#[cfg(test)]
#[path = "reviews_tests.rs"]
mod tests;
