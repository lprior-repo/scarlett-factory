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
) -> Result<Vec<scarlett_core::daily::reviews::WeeklyImprovement>, GoalReadError> {
    use scarlett_core::daily::reviews::{ImprovementDecision, WeeklyImprovement};
    let Some(file) = file else { return Ok(Vec::new()) };
    let report = goals::measure(pool, file, org_id, project_id, Some(cutoff)).await?;
    let rows = sqlx::query_as::<_, (String, DateTime<Utc>, String)>(
        "SELECT objective_id, objective_since, decision FROM public.factory_improvement_decisions WHERE org_id=$1 AND project_id=$2 AND decided_at < $3 LIMIT 25",
    ).bind(org_id).bind(project_id).bind(cutoff).fetch_all(pool).await?;
    let mut reviews = Vec::new();
    for goal in report.goals {
        let Some(improvement) = goal.improvement else { continue };
        let Some(target) = goal.key_results.iter().find(|result| result.metric == improvement.loop_metric) else { continue };
        let counterweight = goal.key_results.iter().find(|result| result.metric == improvement.counterweight);
        let decision = rows.iter().find(|(id, since, _)| *id == goal.id && *since == goal.since)
            .and_then(|(_, _, value)| match value.as_str() {
                "keep" => Some(ImprovementDecision::Keep),
                "change" => Some(ImprovementDecision::Change),
                "roll_back" => Some(ImprovementDecision::RollBack),
                _ => None,
            });
        reviews.push(WeeklyImprovement {
            objective_id: goal.id, title: goal.title, target_metric: improvement.loop_metric,
            target_percent: target.target_percent, result_percent: target.current_percent,
            counterweight: improvement.counterweight,
            counterweight_percent: counterweight.and_then(|result| result.current_percent),
            counterweight_floor_percent: improvement.baseline_percent, decision,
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
    let Some((file, (from, to))) = file.zip(monthly_bounds(date, zone)) else {
        return Ok(None);
    };
    if !file.for_project(project_id).any(|goal| goal.since < to) {
        return Ok(None);
    }
    let current = goals::measure(pool, file, org_id, project_id, Some(to)).await?;
    let previous = goals::measure(pool, file, org_id, project_id, Some(from)).await?;
    let goals: Vec<_> = current
        .goals
        .into_iter()
        .filter(|goal| goal.since < to)
        .filter_map(|goal| {
            let earlier = previous
                .goals
                .iter()
                .find(|old| old.id == goal.id && old.since < from);
            goal_progress(goal, earlier)
        })
        .collect();
    Ok((!goals.is_empty()).then_some(MonthlyGoals { from, to, goals }))
}

fn monthly_bounds<Z: TimeZone>(
    date: NaiveDate,
    zone: &Z,
) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let to = date.with_day(1)?;
    let from = to.pred_opt()?.with_day(1)?;
    Some((due(from, zone), due(to, zone)))
}

fn goal_progress(goal: GoalReport, previous: Option<&GoalReport>) -> Option<GoalProgress> {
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
    })
}

fn key_result_progress(
    result: KeyResultReport,
    previous: Option<&KeyResultReport>,
) -> Option<KeyResultProgress> {
    Some(KeyResultProgress {
        id: result.id,
        metric: result.metric,
        target_percent: result.target_percent?,
        progress_percent: Measure::of(&[
            previous.and_then(|old| old.current_percent),
            result.current_percent,
        ]),
        cards: result.cards,
        previous_cards: previous.and_then(|old| old.cards),
        runs: result.runs,
        previous_runs: previous.and_then(|old| old.runs),
    })
}
