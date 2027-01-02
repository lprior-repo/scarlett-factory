use chrono::{DateTime, Utc};
use scarlett_core::goals::{PlanningCycle, PlanningTargets};
use sqlx::PgPool;

pub(crate) fn cutoff(cycle: PlanningCycle, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    match cycle {
        PlanningCycle::Weekly => now.checked_sub_days(chrono::Days::new(14)),
        PlanningCycle::Monthly => now.checked_sub_months(chrono::Months::new(2)),
    }
}

pub(super) async fn sweep(pool: &PgPool, org: &str, project: &str, objective: &str, targets: PlanningTargets, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let Some(cutoff) = cutoff(targets.cycle, now) else { return Ok(0) };
    let result = sqlx::query(
        "WITH candidates AS ( \
          SELECT b.id FROM factory_board_items b WHERE b.org_id=$1 AND b.factory_project_id=$2 \
          AND b.metadata->>'objectiveId'=$3 AND b.metadata->>'planType'='planned' AND b.created_at <= $4 \
          AND NOT EXISTS (SELECT 1 FROM scarlett.event e WHERE e.org_id=b.org_id AND e.factory_project_id=b.factory_project_id AND e.work_item_id IN (b.id::text,b.work_item_id) AND e.kind='run_start') \
          AND NOT EXISTS (SELECT 1 FROM factory_run_bindings r WHERE r.org_id=b.org_id AND r.factory_project_id=b.factory_project_id AND r.work_item_id IN (b.id::text,b.work_item_id) AND r.status='active') \
          AND NOT EXISTS (SELECT 1 FROM jsonb_array_elements(b.stage_history) s WHERE s->>'stage' IN ('execute','implement','in-progress','done','canceled')) \
          AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id=b.id AND t.org_id=b.org_id AND t.factory_project_id=b.factory_project_id) \
          ORDER BY b.created_at,b.id LIMIT 100 FOR UPDATE SKIP LOCKED \
        ) UPDATE factory_board_items b SET metadata=jsonb_set(b.metadata::jsonb,'{planType}',to_jsonb('aged'::text)), \
          stages=jsonb_build_array('canceled'::text), \
          stage_history=COALESCE((SELECT jsonb_agg(CASE WHEN s.value->>'exitedAt' IS NULL AND b.stages ? (s.value->>'stage') THEN s.value || jsonb_build_object('exitedAt',$5::timestamptz,'exitedBy','aged-sweep') ELSE s.value END ORDER BY s.ordinality) FROM jsonb_array_elements(b.stage_history) WITH ORDINALITY s(value,ordinality)), '[]'::jsonb) || jsonb_build_array(jsonb_build_object('stage','canceled','enteredAt',$5::timestamptz,'by','aged-sweep')), \
          revision=b.revision+1,updated_at=$5,changed_at=$5 \
        FROM candidates c WHERE b.id=c.id AND b.org_id=$1 AND b.factory_project_id=$2"
    ).bind(org).bind(project).bind(objective).bind(cutoff).bind(now).execute(pool).await?;
    Ok(result.rows_affected())
}
