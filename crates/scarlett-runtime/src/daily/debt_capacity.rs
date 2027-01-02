use chrono::{DateTime, Utc};
use scarlett_core::daily::DebtCapacityReview;
use scarlett_core::goals::{GoalsFile, PlanningCycle, PlanningTargets};
use sqlx::PgPool;

pub(super) async fn report(pool: &PgPool, file: Option<&GoalsFile>, org_id: &str, project_id: &str, to: DateTime<Utc>) -> Result<Vec<DebtCapacityReview>, sqlx::Error> {
    let Some(file) = file else { return Ok(Vec::new()) };
    let mut reviews = Vec::new();
    for objective in file.for_project(project_id).filter(|goal| goal.since < to) {
        let targets = objective.planning_targets.unwrap_or_else(|| PlanningTargets::for_domain(objective.domain));
        let boundary = |cycles| match targets.cycle {
            PlanningCycle::Weekly => to.checked_sub_signed(chrono::Duration::days(i64::from(cycles) * 7)),
            PlanningCycle::Monthly => to.checked_sub_months(chrono::Months::new(cycles)),
        };
        let (Some(from), Some(first), Some(second), Some(third)) = (boundary(4), boundary(3), boundary(2), boundary(1)) else { continue };
        if objective.since > from { continue; }
        let (debt_first, debt_second, earlier_features, later_features): (i64, i64, i64, i64) = sqlx::query_as(
            "WITH delivered AS (SELECT b.metadata->>'flowItem' AS kind, min(scarlett.try_timestamptz(s->>'enteredAt')) AS at \
             FROM factory_board_items b CROSS JOIN LATERAL jsonb_array_elements(b.stage_history) s \
             WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.metadata->>'objectiveId'=$3 \
             AND b.metadata->>'flowItem' IN ('feature','debt') AND s->>'stage'='done' \
             AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id=b.id AND t.org_id=b.org_id AND t.factory_project_id=b.factory_project_id) \
             GROUP BY b.id,b.metadata->>'flowItem') \
             SELECT count(*) FILTER (WHERE kind='debt' AND at >= $5 AND at < $6)::bigint, \
                    count(*) FILTER (WHERE kind='debt' AND at >= $6 AND at < $7)::bigint, \
                    count(*) FILTER (WHERE kind='feature' AND at >= $4 AND at < $5)::bigint, \
                    count(*) FILTER (WHERE kind='feature' AND at >= $7 AND at < $8)::bigint FROM delivered"
        ).bind(org_id).bind(project_id).bind(&objective.id).bind(from).bind(first)
         .bind(second).bind(third).bind(to).fetch_one(pool).await?;
        let debt_cycles = [debt_first, debt_second];
        reviews.push(DebtCapacityReview { objective_id: objective.id.clone(), title: objective.title.clone(), from, to, debt_cycles, earlier_features, later_features, capacity_increased: (debt_cycles.iter().all(|count| *count > 0)).then_some(later_features > earlier_features) });
    }
    Ok(reviews)
}
