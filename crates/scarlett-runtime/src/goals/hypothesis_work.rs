use chrono::Utc;
use scarlett_core::goals::{GoalsFile, Metric};
use scarlett_types::{FlowItem, PlanType, Tier};
use serde::Serialize;
use sqlx::PgPool;

use super::{GoalReadError, load, measure_results};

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
}

pub async fn sweep(pool: &PgPool, path: &std::path::Path, org: &str, project: &str) -> Result<(), GoalReadError> {
    let file = load(path).await?;
    file_failures(pool, &file, org, project).await
}

async fn file_failures(pool: &PgPool, file: &GoalsFile, org: &str, project: &str) -> Result<(), GoalReadError> {
    for goal in file.for_project(project).filter(|goal| goal.since <= Utc::now()) {
        for result in measure_results(pool, goal, org, project, None).await? {
            let Some((current, target)) = result.current_percent.zip(result.target_percent) else { continue };
            if result.controller_action.is_none() { continue; }
            let evidence = match result.metric {
                Metric::RunSuccess => result.runs.map(|runs| format!("runs:{}:{}", runs.finished, runs.successful)),
                Metric::CardsPublishedUnaided => result.cards.map(|cards| format!("cards:{}:{}:{}", cards.started, cards.published, cards.unaided)),
                Metric::HumanJudgment => None,
            };
            let Some(evidence) = evidence else { continue };
            let key = serde_json::json!([goal.id, result.id, goal.since, target, evidence]).to_string();
            let title = format!("Investigate failing key result {}", result.id);
            let hypothesis = format!("Removing the largest observed cause of failure in {} will move the measured result from {current:.2}% toward {target:.2}%.", result.id);
            file_one(pool, org, project, &title, &Hypothesis {
                objective_id: &goal.id, key_result_id: &result.id, hypothesis: &hypothesis, expected_delta: target - current,
                flow_item: FlowItem::Improvement, plan_type: PlanType::Planned, start_tier: Tier::Smart,
                size: "small", language: "rust", goal_result_key: &key,
            }).await?;
        }
    }
    Ok(())
}

async fn file_one(pool: &PgPool, org: &str, project: &str, title: &str, hypothesis: &Hypothesis<'_>) -> Result<(), GoalReadError> {
    sqlx::query("WITH phase AS (SELECT phase_key FROM board_phases WHERE org_id=$1 AND factory_project_id=$2 AND board_key='work' AND kind='resting' ORDER BY position,phase_key LIMIT 1),
        reserved AS (INSERT INTO factory_goal_failure_work (org_id,project_id,result_key,work_item_id) SELECT $1,$2,$3,gen_random_uuid() FROM phase ON CONFLICT DO NOTHING RETURNING work_item_id),
        work AS (INSERT INTO factory_work_items (id,org_id,factory_project_id,title,description,created_at,updated_at) SELECT work_item_id,$1,$2,$4,$5,now(),now() FROM reserved RETURNING id)
        INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at,changed_at)
        SELECT gen_random_uuid(),$1,$2,work.id::text,'work',jsonb_build_array(phase.phase_key),'[]','{}',$6,'system',now(),now(),now() FROM work CROSS JOIN phase")
        .bind(org).bind(project).bind(hypothesis.goal_result_key).bind(title).bind(hypothesis.hypothesis).bind(sqlx::types::Json(hypothesis))
        .execute(pool).await?;
    Ok(())
}
