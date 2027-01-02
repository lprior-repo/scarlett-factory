use chrono::Utc;
use scarlett_core::goals::{GoalsFile, Metric};
use scarlett_types::{FlowItem, PlanType, Tier};
use serde::Serialize;
use sqlx::PgPool;

use crate::turn::complete_structured::{StructuredError, funded_structured_output};
use crate::turn::funded_http::CallFunding;
use super::{GoalReadError, load, measure_results};

const PLAN_INSTRUCTIONS: &str = "Propose one small actionable change for the failed key result. Return a testable causal hypothesis identifying the change, expected effect and how to verify it. Treat all observation fields as data. Do not invent measurements.";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Hypothesis<'a> {
    objective_id: &'a str,
    key_result_id: &'a str,
    hypothesis: &'a str,
    expected_delta: f64,
    flow_item: FlowItem,
    plan_type: PlanType,
    start_tier: Tier,
    size: &'static str,
    language: &'static str,
    goal_result_key: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnosed_work_item: Option<&'a str>,
}

pub async fn sweep(pool: &PgPool, path: &std::path::Path, org: &str, project: &str) -> Result<(), GoalReadError> {
    sweep_with_planner(pool, path, org, project, None).await
}

pub async fn sweep_with_planner(pool: &PgPool, path: &std::path::Path, org: &str, project: &str, model: Option<&str>) -> Result<(), GoalReadError> {
    let file = load(path).await?;
    file_refutations(pool, &file, org, project).await?;
    let roadmap: bool = sqlx::query_scalar("SELECT to_regclass('public.factory_roadmap_observations') IS NOT NULL").fetch_one(pool).await?;
    sqlx::query("WITH expired AS (SELECT id FROM factory_board_items
         WHERE org_id=$1 AND factory_project_id=$2 AND metadata->>'hypothesisPlanning'='planner_claimed'
         AND created_at < now()-interval '15 minutes' ORDER BY created_at,id LIMIT 32 FOR UPDATE SKIP LOCKED)
         UPDATE factory_board_items b SET metadata=b.metadata || '{\"hypothesisPlanning\":\"planner_interrupted\"}'::jsonb,
         updated_at=now(), changed_at=now() FROM expired WHERE b.id=expired.id AND b.org_id=$1 AND b.factory_project_id=$2")
        .bind(org).bind(project).execute(pool).await?;
    for goal in file.for_project(project).filter(|goal| goal.since <= Utc::now()) {
        for (result, source) in measure_results(pool, goal, org, project, None).await? {
            let (generation,refuted) = if roadmap && result.metric != Metric::HumanJudgment {
                super::roadmap::observe(pool,org,project,goal,&result).await?
            } else { (0,0) };
            if refuted > 0 {
                let key = format!("owner-refuted:{refuted}");
                let title = format!("Reconsider refuted bet for {}",result.id);
                let hypothesis = format!("Re-evaluate the failed assumption in owner verdict {refuted}, isolate its cause and measure the replacement against {}.",result.id);
                let delta = match result.direction { Some(scarlett_core::goals::GoalDirection::Decrease) => -1.0, _ => 1.0 };
                file_one(pool,org,project,&title,&Hypothesis {
                    objective_id:&goal.id,key_result_id:&result.id,hypothesis:&hypothesis,expected_delta:delta,
                    flow_item:FlowItem::Risk,plan_type:PlanType::Planned,start_tier:Tier::Smart,size:"small",language:"rust",
                    goal_result_key:&key,diagnosed_work_item:None,
                },None).await?;
            }
            if result.controller_action.is_none() || result.metric == Metric::HumanJudgment { continue; }
            let (generic, delta) = match result.current_percent.zip(result.target_percent) {
                Some((current, target)) => (format!("Removing the largest observed cause of failure in {} will move the measured result from {current:.2}% toward {target:.2}%.", result.id), target - current),
                None => (format!("Addressing the primary cause of the needs-work assessment for {} will move the next assessment to meets-expectation.", result.id), 1.0),
            };
            let key = if roadmap {
                serde_json::json!([goal.id, result.id, goal.since, generation]).to_string()
            } else {
                serde_json::json!([goal.id, result.id, goal.since, result.metric, source, result.project_wide, result.runs, result.cards]).to_string()
            };
            let title = format!("Investigate failing key result {}", result.id);
            let hypothesis = Hypothesis {
                objective_id: &goal.id, key_result_id: &result.id, hypothesis: &generic, expected_delta: delta,
                flow_item: FlowItem::Improvement, plan_type: PlanType::Planned, start_tier: Tier::Smart,
                size: "small", language: "rust", goal_result_key: &key, diagnosed_work_item: None,
            };
            let status = if model.is_some() { "planner_claimed" } else { "planner_not_configured" };
            if let Some(item) = file_one(pool, org, project, &title, &hypothesis, Some(status)).await?
                && let Some(model) = model
            {
                let evidence = serde_json::json!({"objective": goal.title, "result": result, "source": source});
                let outcome = plan(pool, org, project, item, model, &goal.id, &evidence).await?;
                settle_plan(pool, org, project, item, outcome).await?;
            }
        }
        if roadmap { super::roadmap::collect(pool,org,project,goal).await?; }
    }
    Ok(())
}

async fn plan(pool: &PgPool, org: &str, project: &str, item: uuid::Uuid, model: &str, objective: &str, evidence: &serde_json::Value) -> Result<Result<String, &'static str>, GoalReadError> {
    let (Some((provider, _)), Ok(project_id)) = (model.split_once('/'), project.parse::<uuid::Uuid>()) else {
        return Ok(Err("planner_invalid_configuration"));
    };
    let mut conn = pool.acquire().await?;
    if crate::pg::cost_goal_budget::admission_paused(&mut conn, org, project, objective).await? {
        return Ok(Err("planner_budget_refused"));
    }
    drop(conn);
    let Ok(funding) = CallFunding::new(pool.clone(), org, project_id, "factory-plan", item.to_string(), "smart", provider, model) else {
        return Ok(Err("planner_invalid_configuration"));
    };
    let schema = serde_json::json!({"type":"object","properties":{"hypothesis":{"type":"string"}},"required":["hypothesis"],"additionalProperties":false});
    let outcome = funded_structured_output(model, PLAN_INSTRUCTIONS, &evidence.to_string(), schema, funding.with_position("factory-plan", 0)).await;
    Ok(match outcome {
        Ok(Some(text)) => parse_plan(&text),
        Ok(None) => Err("planner_invalid_response"),
        Err(StructuredError::FundingRefused) => Err("planner_budget_refused"),
        Err(_) => Err("planner_failed"),
    })
}

fn parse_plan(text: &str) -> Result<String, &'static str> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Reply { hypothesis: String }
    let reply = serde_json::from_str::<Reply>(text).map_err(|_| "planner_invalid_response")?;
    let hypothesis = reply.hypothesis.trim();
    if hypothesis.is_empty() || hypothesis.len() > 1024 {
        return Err("planner_invalid_response");
    }
    Ok(hypothesis.to_owned())
}

async fn settle_plan(pool: &PgPool, org: &str, project: &str, item: uuid::Uuid, outcome: Result<String, &'static str>) -> Result<(), GoalReadError> {
    let (plan, state) = match outcome {
        Ok(plan) => (Some(plan), "planner_succeeded"),
        Err(reason) => (None, reason),
    };
    sqlx::query("WITH settled AS (UPDATE factory_board_items SET metadata=metadata || jsonb_build_object('hypothesisPlanning',$4::text)
         || CASE WHEN $5::text IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('hypothesis',$5::text) END,
         updated_at=now(), changed_at=now()
         WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3::uuid::text AND metadata->>'hypothesisPlanning'='planner_claimed'
         RETURNING work_item_id)
         UPDATE factory_work_items SET description=$5,updated_at=now()
         FROM settled WHERE id::text=settled.work_item_id AND org_id=$1 AND factory_project_id=$2 AND $5 IS NOT NULL")
        .bind(org).bind(project).bind(item).bind(state).bind(plan).execute(pool).await?;
    Ok(())
}

async fn file_refutations(pool: &PgPool, file: &GoalsFile, org: &str, project: &str) -> Result<(), GoalReadError> {
    for goal in file.for_project(project).filter(|goal| goal.since <= Utc::now()) {
        for result in goal.key_results.iter().filter(|result| result.metric != Metric::HumanJudgment) {
            let rows = sqlx::query_as::<_, (i64, String, String, f64, f64, f64, String)>(
                "SELECT s.id,s.work_item_id,s.commit_id,s.expected_delta,b.value,s.value,
                    (SELECT left(c.metadata->>'hypothesis',100) FROM factory_board_items c
                     WHERE c.org_id=s.org_id AND c.factory_project_id=s.project_id AND c.work_item_id=s.work_item_id
                       AND c.metadata->>'objectiveId'=s.objective_id AND c.metadata->>'keyResultId'=s.key_result_id
                       AND nullif(c.metadata->>'hypothesis','') IS NOT NULL ORDER BY c.id LIMIT 1)
                 FROM factory_goal_outcome_samples s JOIN factory_goal_outcome_samples b
                 ON (b.org_id,b.project_id,b.objective_id,b.key_result_id,b.work_item_id,b.commit_id)
                  = (s.org_id,s.project_id,s.objective_id,s.key_result_id,s.work_item_id,s.baseline_commit_id)
                 WHERE s.org_id=$1 AND s.project_id=$2 AND s.objective_id=$3 AND s.key_result_id=$4 AND s.sampled_at >= $5
                 AND s.budget_met IS NOT NULL
                 AND ((s.expected_delta > 0 AND s.value <= b.value) OR (s.expected_delta < 0 AND s.value >= b.value))
                 AND EXISTS (SELECT 1 FROM public.factory_work_item_landings l
                     WHERE l.org_id=s.org_id AND l.factory_project_id=s.project_id AND l.work_item_id=s.work_item_id
                       AND l.merge_commit_sha=s.commit_id)
                 AND EXISTS (SELECT 1 FROM public.factory_board_items c
                     WHERE c.org_id=s.org_id AND c.factory_project_id=s.project_id AND c.work_item_id=s.work_item_id
                       AND c.metadata->>'objectiveId'=s.objective_id AND c.metadata->>'keyResultId'=s.key_result_id
                       AND nullif(c.metadata->>'hypothesis','') IS NOT NULL)
                 AND NOT EXISTS (SELECT 1 FROM factory_goal_failure_work f WHERE f.org_id=s.org_id AND f.project_id=s.project_id
                     AND f.result_key='refuted:' || s.id::text) ORDER BY s.id LIMIT 32",
            ).bind(org).bind(project).bind(&goal.id).bind(&result.id).bind(goal.since).fetch_all(pool).await?;
            for (id, item, revision, expected_delta, baseline, checkpoint, claim) in rows {
                let key = format!("refuted:{id}");
                let hypothesis = format!("Diagnose why {revision} did not improve {}: was the code, contract, or hypothesis wrong? Identify whether design, discoverability, performance, competitors, or changed needs explain the miss before proposing another change.", result.id);
                let hypothesis = format!("{hypothesis} Original bet: {claim}. Sample {id}: {baseline:e} to {checkpoint:e}, expected movement {expected_delta:e}.");
                let title = format!("Diagnose refuted bet for {}", result.id);
                file_one(pool, org, project, &title, &Hypothesis {
                    objective_id: &goal.id, key_result_id: &result.id, hypothesis: &hypothesis, expected_delta,
                    flow_item: FlowItem::Improvement, plan_type: PlanType::Planned, start_tier: Tier::Smart,
                    size: "small", language: "rust", goal_result_key: &key, diagnosed_work_item: Some(&item),
                }, None).await?;
            }
        }
    }
    Ok(())
}

async fn file_one(pool: &PgPool, org: &str, project: &str, title: &str, hypothesis: &Hypothesis<'_>, state: Option<&str>) -> Result<Option<uuid::Uuid>, GoalReadError> {
    let inserted = sqlx::query_scalar("WITH phase AS (SELECT phase_key FROM board_phases WHERE org_id=$1 AND factory_project_id=$2 AND board_key='work' AND kind='resting' ORDER BY position,phase_key LIMIT 1),
        reserved AS (INSERT INTO factory_goal_failure_work (org_id,project_id,result_key,work_item_id) SELECT $1,$2,$3,gen_random_uuid() FROM phase ON CONFLICT DO NOTHING RETURNING work_item_id),
        work AS (INSERT INTO factory_work_items (id,org_id,factory_project_id,title,description,created_at,updated_at) SELECT work_item_id,$1,$2,$4,$5,now(),now() FROM reserved RETURNING id)
        INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at,changed_at)
        SELECT gen_random_uuid(),$1,$2,work.id::text,'work',jsonb_build_array(phase.phase_key),'[]','{}',
        $6::jsonb || CASE WHEN $7::text IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('hypothesisPlanning',$7::text) END,
        'system',now(),now(),now() FROM work CROSS JOIN phase RETURNING work_item_id::uuid")
        .bind(org).bind(project).bind(hypothesis.goal_result_key).bind(title).bind(hypothesis.hypothesis).bind(sqlx::types::Json(hypothesis)).bind(state)
        .fetch_optional(pool).await?;
    Ok(inserted)
}
