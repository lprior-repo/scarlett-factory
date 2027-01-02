use chrono::Utc;
use scarlett_core::goals::{CandidatePlan, Objective, PlanningCandidate, PlanningTargets, select_candidates};
use scarlett_types::{FlowItem, PlanType};
use sqlx::PgPool;

use super::GoalReadError;

const CANDIDATES_SQL: &str = "
SELECT candidate.id, candidate.title, kinds.kind, plans.plan
FROM (VALUES ('feature'), ('defect'), ('risk'), ('debt'), ('improvement')) AS kinds(kind)
CROSS JOIN (VALUES ('planned'), ('unplanned')) AS plans(plan)
CROSS JOIN LATERAL (
    SELECT b.id::text AS id, w.title, b.created_at
    FROM factory_board_items b
    JOIN factory_work_items w ON w.id::text = b.work_item_id
      AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id
    WHERE b.org_id = $1 AND b.factory_project_id = $2
      AND b.metadata->>'objectiveId' = $3
      AND b.metadata->>'keyResultId' = ANY($6::text[])
      AND jsonb_typeof(b.metadata->'hypothesis') = 'string'
      AND b.metadata->>'hypothesis' ~ '[^[:space:]]'
      AND octet_length(b.metadata->>'hypothesis') <= 1024
      AND jsonb_typeof(b.metadata->'expectedDelta') = 'number'
      AND b.metadata->'expectedDelta' <> '0'::jsonb
      AND b.metadata->>'flowItem' = kinds.kind AND b.metadata->>'planType' = plans.plan
      AND b.created_at <= $4
      AND EXISTS (
          SELECT 1 FROM board_phases p
          WHERE p.org_id = b.org_id AND p.factory_project_id = b.factory_project_id
            AND p.board_key = COALESCE(b.board, 'work') AND p.kind = 'resting'
            AND b.stages ? p.phase_key
      )
      AND NOT EXISTS (
          SELECT 1 FROM scarlett.event e
          WHERE e.org_id = b.org_id AND e.factory_project_id = b.factory_project_id
            AND e.kind = 'run_start' AND e.work_item_id = b.id::text
      )
      AND NOT EXISTS (
          SELECT 1 FROM factory_board_item_tombstones t
          WHERE t.org_id = b.org_id AND t.factory_project_id = b.factory_project_id AND t.id = b.id
      )
    ORDER BY b.created_at, b.id::text
    LIMIT $5
) candidate
ORDER BY candidate.created_at, candidate.id";

pub(super) async fn candidate_plan(
    pool: &PgPool,
    objective: &Objective,
    org_id: &str,
    project_id: &str,
    targets: PlanningTargets,
    capacity: u16,
    improvement_share_percent: u8,
) -> Result<CandidatePlan, GoalReadError> {
    let reserved = (u32::from(capacity) * u32::from(improvement_share_percent)).div_ceil(100) as u16;
    let now = Utc::now();
    if objective.since > now {
        let mut plan = select_candidates(targets, capacity, []);
        plan.inputs = objective.planning_inputs.clone();
        plan.reserved_improvement = reserved;
        return Ok(plan);
    }
    let keys: Vec<&str> = objective.key_results.iter()
        .filter(|key| key.metric != scarlett_core::goals::Metric::HumanJudgment)
        .map(|key| key.id.as_str()).collect();
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(CANDIDATES_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(&objective.id)
        .bind(now)
        .bind(i64::from(capacity))
        .bind(keys)
        .fetch_all(pool)
        .await?;
    let candidates = rows.into_iter().filter_map(|(card_id, title, kind, plan)| {
        Some(PlanningCandidate {
            card_id,
            title,
            flow_item: kind.parse::<FlowItem>().ok()?,
            plan_type: plan.parse::<PlanType>().ok()?,
        })
    });
    let mut improvement = Vec::new();
    let mut ordinary = Vec::new();
    for candidate in candidates {
        if candidate.flow_item == FlowItem::Improvement {
            if improvement.len() < usize::from(reserved) { improvement.push(candidate); }
        } else {
            ordinary.push(candidate);
        }
    }
    let mut plan = select_candidates(targets, capacity.saturating_sub(reserved), ordinary);
    plan.capacity = capacity;
    plan.reserved_improvement = reserved;
    plan.candidates.extend(improvement);
    plan.inputs = objective.planning_inputs.clone();
    Ok(plan)
}
