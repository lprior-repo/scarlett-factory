use chrono::{DateTime, Utc};
use scarlett_core::daily::{DailyDecisions, PendingBudgetDecision};
use scarlett_core::goals::{GoalsFile, PlanningTargets};
use sqlx::PgPool;

pub(super) async fn report(pool: &PgPool, file: Option<&GoalsFile>, org: &str, project: &str, to: DateTime<Utc>) -> Result<DailyDecisions, sqlx::Error> {
    let pending_budgets = if let Ok(project) = uuid::Uuid::parse_str(project) {
        sqlx::query_as::<_, (String, Option<String>, String, String, i64, i64)>(
            "SELECT a.id::text,b.goal_id,b.tier,b.unit,a.requested_limit-a.current_limit,
                CASE WHEN jsonb_typeof(a.blocked_work_item_ids)='array' THEN jsonb_array_length(a.blocked_work_item_ids)::bigint ELSE 0 END
             FROM public.factory_cost_approvals a JOIN public.factory_cost_budgets b
                ON b.id=a.budget_id AND b.org_id=a.org_id AND b.project_id=a.project_id
             WHERE a.org_id=$1 AND a.project_id=$2 AND a.created_at < $3
               AND (a.expires_at IS NULL OR a.expires_at >= $3)
               AND (a.decided_at >= $3 OR (a.decided_at IS NULL AND a.status='pending'))
             ORDER BY a.created_at DESC,a.id DESC LIMIT 50",
        ).bind(org).bind(project).bind(to).fetch_all(pool).await?.into_iter()
            .map(|(id,goal_id,tier,unit,increase,blocked_items)| PendingBudgetDecision { id,goal_id,tier,unit,increase,blocked_items })
            .collect()
    } else { Vec::new() };
    let aged_items = aged_items(pool, file, org, project, to).await?;
    Ok(DailyDecisions { pending_budgets, aged_items })
}

async fn aged_items(pool: &PgPool, file: Option<&GoalsFile>, org: &str, project: &str, to: DateTime<Utc>) -> Result<Vec<String>, sqlx::Error> {
    let Some((file, next)) = file.zip(to.checked_add_days(chrono::Days::new(1))) else { return Ok(Vec::new()) };
    let (ids, cutoffs): (Vec<_>, Vec<_>) = file.for_project(project).filter(|goal| goal.since < to).filter_map(|goal| {
        let targets = goal.planning_targets.unwrap_or_else(|| PlanningTargets::for_domain(goal.domain));
        crate::goals::aged::cutoff(targets.cycle, next).map(|cutoff| (goal.id.as_str(), cutoff))
    }).unzip();
    if ids.is_empty() { return Ok(Vec::new()) };
    sqlx::query_scalar(
        "SELECT DISTINCT b.work_item_id FROM public.factory_board_items b
         JOIN unnest($4::text[], $5::timestamptz[]) c(objective,cutoff) ON b.metadata->>'objectiveId'=c.objective
         WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.metadata->>'planType' IN ('planned','aged')
           AND b.created_at < $3 AND b.created_at <= c.cutoff
           AND NOT EXISTS (SELECT 1 FROM public.factory_board_item_tombstones t WHERE t.org_id=b.org_id
             AND t.factory_project_id=b.factory_project_id AND t.id=b.id AND t.deleted_at < $3)
           AND NOT EXISTS (SELECT 1 FROM scarlett.event e WHERE e.org_id=b.org_id AND e.factory_project_id=b.factory_project_id
             AND e.work_item_id IN (b.id::text,b.work_item_id) AND e.kind='run_start' AND e.at < $3)
           AND NOT EXISTS (SELECT 1 FROM public.factory_run_bindings r WHERE r.org_id=b.org_id AND r.factory_project_id=b.factory_project_id
             AND r.work_item_id IN (b.id::text,b.work_item_id) AND r.created_at < $3
             AND (r.status='active' OR r.revoked_at >= $3))
           AND NOT EXISTS (SELECT 1 FROM jsonb_array_elements(b.stage_history) s
             WHERE s->>'stage' IN ('execute','implement','in-progress','done','canceled')
             AND scarlett.try_timestamptz(s->>'enteredAt') < $3)
         ORDER BY b.work_item_id LIMIT 50",
    ).bind(org).bind(project).bind(to).bind(ids).bind(cutoffs).fetch_all(pool).await
}
