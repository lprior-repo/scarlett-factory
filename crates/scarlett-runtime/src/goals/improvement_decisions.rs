use std::path::Path;

use scarlett_core::daily::reviews::{ImprovementDecision, RecordImprovementDecision};
use sqlx::PgPool;

use super::{GoalReadError, load};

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
    sqlx::query("INSERT INTO public.factory_improvement_decisions (org_id, project_id, objective_id, objective_since, decision, decided_by) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (org_id, project_id, objective_id, objective_since) DO UPDATE SET decision=EXCLUDED.decision, decided_by=EXCLUDED.decided_by, decided_at=clock_timestamp()")
        .bind(org_id).bind(project_id).bind(&goal.id).bind(goal.since).bind(decision).bind(owner)
        .execute(pool).await?;
    Ok(true)
}
