use super::{Objective, PlanningCycle, PlanningTargets, PgPool, json};
use scarlett_core::goals::KeyResultReport;

pub(in crate::goals) async fn observe(pool: &PgPool, org: &str, project: &str, goal: &Objective, result: &KeyResultReport) -> sqlx::Result<(i64,i64)> {
    let cycle = match goal.planning_targets.unwrap_or_else(|| PlanningTargets::for_domain(goal.domain)).cycle {
        PlanningCycle::Weekly => "week", PlanningCycle::Monthly => "month",
    };
    let state = if result.current_percent.is_none() { "unmeasured" } else if result.controller_action.is_some() { "failing" } else { "met" };
    let state = json!([goal.since,result.metric,result.target_percent,result.direction,state]).to_string();
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(jsonb_build_array('roadmap'::text,$1::text,$2::text)::text,0))")
        .bind(org).bind(project).execute(&mut *tx).await?;
    let (start,refuted): (chrono::NaiveDate,i64) = sqlx::query_as("SELECT date_trunc($5,now() AT TIME ZONE 'UTC')::date,coalesce(max(v.id),0)
        FROM factory_goal_bet_verdicts v WHERE v.org_id=$1 AND v.project_id=$2 AND v.objective_id=$3 AND v.objective_since=$6 AND v.verdict='refuted'
          AND EXISTS(SELECT 1 FROM factory_board_items b WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.work_item_id=v.work_item_id
          AND b.metadata->>'objectiveId'=$3 AND b.metadata->>'keyResultId'=$4)")
        .bind(org).bind(project).bind(&goal.id).bind(&result.id).bind(cycle).bind(goal.since).fetch_one(&mut *tx).await?;
    let prior: Option<(String,chrono::NaiveDate,i64,i64)> = sqlx::query_as("SELECT observed_state,cycle_start,last_refutation,generation FROM factory_roadmap_observations
        WHERE org_id=$1 AND factory_project_id=$2 AND objective_id=$3 AND key_result_id=$4")
        .bind(org).bind(project).bind(&goal.id).bind(&result.id).fetch_optional(&mut *tx).await?;
    let changed = prior.as_ref().is_some_and(|p| p.0 != state);
    let new_cycle = prior.as_ref().is_none_or(|p| p.1 != start);
    let failed = prior.as_ref().map_or(0,|p| p.2) < refuted;
    let mut generation = prior.as_ref().map_or(0,|p| p.3);
    if changed || new_cycle || failed {
        generation = generation.saturating_add(1);
        sqlx::query("INSERT INTO factory_roadmap_observations(org_id,factory_project_id,objective_id,key_result_id,observed_state,cycle_start,last_refutation,generation)
          VALUES ($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT (org_id,factory_project_id,objective_id,key_result_id) DO UPDATE
          SET observed_state=excluded.observed_state,cycle_start=excluded.cycle_start,last_refutation=excluded.last_refutation,generation=excluded.generation")
            .bind(org).bind(project).bind(&goal.id).bind(&result.id).bind(state).bind(start).bind(refuted).bind(generation).execute(&mut *tx).await?;
        for (trigger,reason) in [(changed,"key_result_changed"),(new_cycle,"cycle_started"),(failed,"bet_refuted")] {
            if !trigger { continue; }
            sqlx::query("INSERT INTO factory_roadmap_replans(org_id,factory_project_id,reason,source_key) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING")
                .bind(org).bind(project).bind(reason).bind(json!([goal.id,result.id,generation]).to_string()).execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    Ok((generation,refuted))
}

pub(in crate::goals) async fn collect(pool: &PgPool, org: &str, project: &str, goal: &Objective) -> sqlx::Result<()> {
    let keys: Vec<_> = goal.key_results.iter().filter(|key| key.target_percent.is_some()).map(|key| key.id.as_str()).collect();
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(jsonb_build_array('roadmap'::text,$1::text,$2::text)::text,0))")
        .bind(org).bind(project).execute(&mut *tx).await?;
    sqlx::query("WITH space AS (SELECT greatest(0,100-count(*)) AS slots FROM factory_roadmap_items r
        JOIN factory_board_items b ON b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id AND b.id::text=r.card_id
        WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.state IN ('proposed','approved')
          AND NOT EXISTS(SELECT 1 FROM factory_work_item_landings l WHERE l.org_id=$1 AND l.factory_project_id=$2 AND l.work_item_id IN (b.work_item_id,r.card_id))
          AND NOT EXISTS(SELECT 1 FROM factory_board_item_tombstones t WHERE t.org_id=$1 AND t.factory_project_id=$2 AND t.id=b.id)),
        candidates AS (SELECT b.id,b.metadata,b.created_at,b.created_by FROM factory_board_items b
          JOIN factory_work_items w ON w.org_id=b.org_id AND w.factory_project_id=b.factory_project_id AND w.id::text=b.work_item_id
          WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.metadata->>'objectiveId'=$3 AND b.metadata->>'keyResultId'=ANY($4::text[])
          AND b.metadata->>'planType'='planned' AND b.metadata->>'flowItem' IN ('feature','defect','risk','debt','improvement')
          AND b.metadata->>'hypothesisPlanning' IS DISTINCT FROM 'planner_claimed'
          AND jsonb_typeof(b.metadata->'hypothesis')='string' AND btrim(b.metadata->>'hypothesis')<>'' AND octet_length(b.metadata->>'hypothesis')<=1024
          AND jsonb_typeof(b.metadata->'expectedDelta')='number' AND b.metadata->'expectedDelta'<>'0'::jsonb
          AND NOT EXISTS(SELECT 1 FROM factory_roadmap_items r WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.card_id=b.id::text)
          AND NOT EXISTS(SELECT 1 FROM factory_board_item_tombstones t WHERE t.org_id=$1 AND t.factory_project_id=$2 AND t.id=b.id)
          AND NOT factory_roadmap_started($1,$2,b.id::text,b.work_item_id)
          AND NOT EXISTS (SELECT 1 FROM jsonb_array_elements(b.stage_history) h WHERE h->>'stage' IN ('done','execute','implement','in-progress','canceled'))
          ORDER BY b.created_at,b.id LIMIT (SELECT least(32,slots) FROM space) FOR UPDATE OF b SKIP LOCKED),
        added AS (INSERT INTO factory_roadmap_items(org_id,factory_project_id,card_id,objective_id,key_result_id,hypothesis,expected_delta,flow_item,position,proposed_by,risk)
          SELECT $1,$2,id::text,$3,metadata->>'keyResultId',metadata->>'hypothesis',(metadata->>'expectedDelta')::float8,
            CASE metadata->>'flowItem' WHEN 'improvement' THEN 'debt' ELSE metadata->>'flowItem' END,
            (SELECT coalesce(max(position),0) FROM factory_roadmap_items WHERE org_id=$1 AND factory_project_id=$2)+row_number() OVER(ORDER BY created_at,id)::integer,
            CASE WHEN metadata ? 'goalResultKey' THEN 'factory-plan' ELSE created_by END,
            CASE WHEN metadata ? 'goalResultKey' THEN 'The predicted movement is unverified. Compare the first post-merge measurement with the baseline.' END
            FROM candidates ON CONFLICT DO NOTHING RETURNING *)
        INSERT INTO factory_roadmap_events(org_id,factory_project_id,roadmap_id,actor,action,after_value)
          SELECT $1,$2,id,proposed_by,'proposed',to_jsonb(added) FROM added")
        .bind(org).bind(project).bind(&goal.id).bind(keys).execute(&mut *tx).await?;
    tx.commit().await
}
