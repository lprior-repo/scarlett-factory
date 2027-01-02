use std::path::Path;

use chrono::{DateTime, Duration, Utc};
use scarlett_core::daily::reviews::{ImprovementDecision, RecordImprovementDecision};
use scarlett_core::goals::Metric;
use sqlx::PgPool;

use super::{GoalReadError, objective_card_publishes, finished_runs, load};

pub(crate) async fn metric_percent(
    pool: &PgPool, org_id: &str, project_id: &str, objective_id: &str, metric: Metric,
    from: DateTime<Utc>, to: DateTime<Utc>,
) -> Result<Option<f64>, GoalReadError> {
    if from >= to { return Ok(None); }
    match metric {
        Metric::RunSuccess => Ok(finished_runs(pool, org_id, project_id, from, Some(to), Some(objective_id)).await?.0.success_percent()),
        Metric::CardsPublishedUnaided => Ok(objective_card_publishes(pool, org_id, project_id, from, Some(to), Some(objective_id)).await?.0.unaided_percent()),
        Metric::HumanJudgment => Ok(None),
    }
}

pub async fn record_improvement_decision(
    pool: &PgPool,
    path: &Path,
    org_id: &str,
    project_id: &str,
    owner: &str,
    input: &RecordImprovementDecision,
) -> Result<bool, GoalReadError> {
    let file = load(path).await?;
    let Some(goal) = file.for_project(project_id).find(|goal| goal.id == input.objective_id && goal.improvement.is_some()) else {
        return Ok(false);
    };
    let decision = match input.decision {
        ImprovementDecision::Keep => "keep",
        ImprovementDecision::Change => "change",
        ImprovementDecision::RollBack => "roll_back",
    };
    let Some(improvement) = &goal.improvement else { return Ok(false) };
    let now = Utc::now();
    let from = (now - Duration::days(7)).max(goal.since);
    let baseline = metric_percent(pool, org_id, project_id, &goal.id, improvement.loop_metric, from, now).await?;
    let metric = match improvement.loop_metric {
        Metric::RunSuccess => "run_success",
        Metric::CardsPublishedUnaided => "cards_published_unaided",
        Metric::HumanJudgment => return Ok(false),
    };
    sqlx::query("INSERT INTO public.factory_improvement_decisions (org_id, project_id, objective_id, objective_since, decision, decided_by, decided_at, metric, baseline_from, baseline_percent) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
        .bind(org_id).bind(project_id).bind(&goal.id).bind(goal.since).bind(decision).bind(owner)
        .bind(now).bind(metric).bind(from).bind(baseline)
        .execute(pool).await?;
    Ok(true)
}
