use std::path::Path;

use scarlett_core::daily::reviews::{BetVerdict, RecordBetVerdict};
use sqlx::PgPool;

use super::{GoalReadError, load};

pub async fn record_bet_verdict(pool: &PgPool, path: &Path, org_id: &str, project_id: &str, owner: &str, input: &RecordBetVerdict) -> Result<bool, GoalReadError> {
    let file = load(path).await?;
    let Some(goal) = file.for_project(project_id).find(|goal| goal.id == input.objective_id) else { return Ok(false) };
    let valid_item = sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM public.factory_work_items WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$3)")
        .bind(org_id).bind(project_id).bind(&input.work_item_id).fetch_one(pool).await?;
    if !valid_item { return Ok(false); }
    let verdict = match input.verdict {
        BetVerdict::Confirmed => "confirmed",
        BetVerdict::Partial => "partial",
        BetVerdict::Refuted => "refuted",
        BetVerdict::Inconclusive => "inconclusive",
    };
    sqlx::query("INSERT INTO public.factory_goal_bet_verdicts (org_id, project_id, objective_id, objective_since, work_item_id, verdict, decided_by) VALUES ($1,$2,$3,$4,$5,$6,$7)")
        .bind(org_id).bind(project_id).bind(&goal.id).bind(goal.since).bind(&input.work_item_id).bind(verdict).bind(owner).execute(pool).await?;
    Ok(true)
}
