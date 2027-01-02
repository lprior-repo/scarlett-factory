use scarlett_core::goals::{GoalsFile, PlanningCandidate, PlanningTargets, select_candidates};
use sqlx::PgConnection;
use uuid::Uuid;

pub(super) async fn rank(
    conn: &mut PgConnection, goals: &GoalsFile, org: Option<&str>,
    filter: &str, now_ms: i64, limit: u16,
) -> sqlx::Result<Vec<Uuid>> {
    let sql = format!("SELECT id,kind,plan,priority FROM (
        SELECT id,kind,plan,created_at,priority,row_number() OVER (PARTITION BY kind,plan ORDER BY priority,created_at,id) AS ordinal
        FROM (
            SELECT factory_deferred_decisions.id,b.metadata->>'flowItem' AS kind,b.metadata->>'planType' AS plan,factory_deferred_decisions.created_at,
              CASE WHEN b.metadata ? 'roadmapId' AND b.metadata->>'roadmapPosition' ~ '^[0-9]{{1,9}}$' THEN (b.metadata->>'roadmapPosition')::int END AS priority
            FROM factory_deferred_decisions CROSS JOIN LATERAL (
                SELECT card.metadata FROM factory_board_items card WHERE card.id::text=factory_deferred_decisions.work_item_id
                AND card.org_id=factory_deferred_decisions.org_id AND card.factory_project_id=factory_deferred_decisions.factory_project_id
                LIMIT 1
            ) b
            WHERE factory_deferred_decisions.factory_project_id=$2 AND b.metadata->>'objectiveId'=$3
             AND ($5::text IS NULL OR factory_deferred_decisions.org_id=$5)
             AND b.metadata->>'flowItem' IN ('feature','defect','risk','debt') AND b.metadata->>'planType' IN ('planned','unplanned')
             AND ((factory_deferred_decisions.status IN ('pending','retry') AND available_at<=to_timestamp($1::bigint/1000.0))
              OR (factory_deferred_decisions.status='leased' AND lease_expires_at<=clock_timestamp()))
             AND NOT factory_planning_blocks_claim(org_id,factory_project_id,work_item_id) AND ({filter})
        ) ready
    ) bounded WHERE ordinal <= $4 ORDER BY priority,created_at,id");
    let mut ordered = Vec::new();
    let mut ranked = Vec::new();
    let now = chrono::Utc::now();
    for goal in goals.objectives.iter().filter(|goal| goal.since <= now).take(100) {
        let capacity = goal.planning_capacity.map_or(limit, |capacity| capacity.min(limit));
        if capacity == 0 { continue; }
        let rows: Vec<(Uuid, String, String, Option<i32>)> = sqlx::query_as(&sql).bind(now_ms)
            .bind(&goal.factory_project_id).bind(&goal.id).bind(i64::from(capacity)).bind(org)
            .fetch_all(&mut *conn).await?;
        let targets = goal.planning_targets.unwrap_or_else(|| PlanningTargets::for_domain(goal.domain));
        ordered.extend(rows.iter().filter_map(|(id,_,_,position)| position.map(|p| (p,*id))).take(usize::from(capacity)));
        let plan = select_candidates(targets, capacity, rows.into_iter().filter_map(|(id, kind, plan, position)| {
            if position.is_some() { return None; }
            Some(PlanningCandidate {card_id:id.to_string(),title:String::new(),flow_item:kind.parse().ok()?,plan_type:plan.parse().ok()?})
        }));
        ranked.extend(plan.candidates.into_iter().filter_map(|entry| Uuid::parse_str(&entry.card_id).ok()));
    }
    if ordered.is_empty() { return Ok(ranked); }
    ordered.sort_unstable();
    Ok(ordered.into_iter().map(|(_,id)| id).chain(ranked).collect())
}
