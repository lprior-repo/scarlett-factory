use chrono::{DateTime, Utc};
use scarlett_core::daily::DebtCapacityReview;
use scarlett_core::goals::{GoalsFile, PlanningCycle, PlanningTargets};
use sqlx::PgPool;

pub(super) async fn report(pool: &PgPool, file: Option<&GoalsFile>, org_id: &str, project_id: &str, to: DateTime<Utc>) -> Result<Vec<DebtCapacityReview>, sqlx::Error> {
    let Some(file) = file else { return Ok(Vec::new()) };
    let mut reviews = Vec::new();
    for objective in file.for_project(project_id).filter(|goal| goal.since < to) {
        let targets = objective.planning_targets.unwrap_or_else(|| PlanningTargets::for_domain(objective.domain));
        let days = match targets.cycle { PlanningCycle::Weekly => 7, PlanningCycle::Monthly => 30 };
        let span = chrono::Duration::days(days);
        let from = to - span * 4;
        if objective.since > from { continue; }
        let rows: Vec<(String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT b.metadata->>'flowItem', min((s->>'enteredAt')::timestamptz) FROM factory_board_items b \
             CROSS JOIN LATERAL jsonb_array_elements(b.stage_history) s \
             WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.metadata->>'objectiveId'=$3 \
             AND b.metadata->>'flowItem' IN ('feature','debt') AND s->>'stage'='done' \
             AND (s->>'enteredAt')::timestamptz >= $4 AND (s->>'enteredAt')::timestamptz < $5 \
             AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id=b.id AND t.org_id=b.org_id AND t.factory_project_id=b.factory_project_id) \
             GROUP BY b.id,b.metadata->>'flowItem'"
        ).bind(org_id).bind(project_id).bind(&objective.id).bind(from).bind(to).fetch_all(pool).await?;
        let mut debt_cycles = [0_i64; 2];
        let mut earlier_features = 0_i64;
        let mut later_features = 0_i64;
        for (kind, at) in rows {
            if kind == "debt" && at >= from + span && at < from + span * 3 {
                let index = usize::from(at >= from + span * 2);
                debt_cycles[index] += 1;
            } else if kind == "feature" {
                if at < from + span { earlier_features += 1; }
                if at >= from + span * 3 { later_features += 1; }
            }
        }
        reviews.push(DebtCapacityReview { objective_id: objective.id.clone(), title: objective.title.clone(), from, to, debt_cycles, earlier_features, later_features, capacity_increased: (debt_cycles.iter().all(|count| *count > 0)).then_some(later_features > earlier_features) });
    }
    Ok(reviews)
}
