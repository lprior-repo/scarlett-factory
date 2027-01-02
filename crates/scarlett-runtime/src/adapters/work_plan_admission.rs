use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgConnection;

pub const REFUSED: &str = "New work needs flow and plan classifications and, when goals are configured, an active goal, key result, hypothesis and expected movement.";

pub struct Decision<'a> {
    pub org: &'a str,
    pub project: &'a str,
    pub evaluation: &'a str,
    pub work_item: Option<&'a str>,
    pub identity: &'a str,
    pub source: Option<&'a str>,
    pub chain: &'a Value,
    pub actor: Option<&'a Value>,
    pub decision: &'a Value,
    pub status: &'a str,
    pub now: DateTime<Utc>,
    pub completed: bool,
}

pub async fn insert(connection: &mut PgConnection, entry: Decision<'_>) -> Result<String, sqlx::Error> {
    let is_start = entry.decision.get("type").and_then(Value::as_str) == Some("invokeSkill")
        && entry.decision.get("role").and_then(Value::as_str) == Some("work")
        && !entry.completed;
    let revision = if is_start {
        match entry.work_item {
            Some(item) => admit(connection, entry.org, entry.project, item).await?,
            None => None,
        }
    } else {
        Some("not-applicable".to_owned())
    };
    let refused = is_start && revision.is_none();
    let id = sqlx::query_scalar(
        "INSERT INTO factory_deferred_decisions (id,org_id,factory_project_id,evaluation_id,
         work_item_id,source_key,idempotency_key,causal_chain,actor,decision,status,attempts,
         delivery_generation,failure_occurrence,available_at,completed_at,created_at,updated_at,
         plan_revision,last_error) VALUES (gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7,$8,$9,
         CASE WHEN $10 THEN 'failed' ELSE $11 END,0,0,0,$12,
         CASE WHEN $13 OR $10 THEN $12 ELSE NULL END,$12,$12,$14,
         CASE WHEN $10 THEN $15 ELSE NULL END) RETURNING id::text"
    ).bind(entry.org).bind(entry.project).bind(entry.evaluation).bind(entry.work_item)
        .bind(entry.source).bind(entry.identity).bind(entry.chain).bind(entry.actor)
        .bind(entry.decision).bind(refused).bind(entry.status).bind(entry.now)
        .bind(entry.completed).bind(revision).bind(REFUSED).fetch_one(connection).await?;
    Ok(id)
}

pub async fn admit(connection: &mut PgConnection, org: &str, project: &str, item: &str) -> Result<Option<String>, sqlx::Error> {
    let prior: Option<String> = sqlx::query_scalar("SELECT plan_revision FROM factory_work_plan_admissions WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3")
        .bind(org).bind(project).bind(item).fetch_optional(&mut *connection).await?;
    if prior.is_some() { return Ok(prior); }
    let metadata: Option<Value> = sqlx::query_scalar(
        "SELECT metadata FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2
         AND (id::text=$3 OR work_item_id=$3) ORDER BY (id::text=$3) DESC LIMIT 1 FOR SHARE",
    ).bind(org).bind(project).bind(item).fetch_optional(&mut *connection).await?.flatten();
    let tags = metadata.as_ref().unwrap_or(&Value::Null);
    if let Some(goal) = tags.get("objectiveId").and_then(Value::as_str)
        && crate::pg::cost_goal_budget::admission_paused(connection, org, project, goal).await?
    {
        return Ok(None);
    }
    if !tags.get("flowItem").and_then(Value::as_str).is_some_and(|value| matches!(value, "feature" | "defect" | "risk" | "debt" | "improvement"))
        || !tags.get("planType").and_then(Value::as_str).is_some_and(|value| matches!(value, "planned" | "unplanned")) {
        return Ok(None);
    }
    let revision = match std::env::var_os(crate::goals::GOALS_FILE_ENV) {
        None => Some("unconfigured".to_owned()),
        Some(path) => crate::goals::work_plan_revision(std::path::Path::new(&path), project, metadata.as_ref().unwrap_or(&Value::Null)).await
            .map_err(|error| sqlx::Error::Protocol(format!("Goal configuration unavailable: {error}")))?,
    };
    if let Some(revision) = &revision {
        sqlx::query("INSERT INTO factory_work_plan_admissions (org_id,factory_project_id,work_item_id,plan_revision) VALUES ($1,$2,$3,$4) ON CONFLICT (org_id,factory_project_id,work_item_id) DO NOTHING")
            .bind(org).bind(project).bind(item).bind(revision).execute(&mut *connection).await?;
        let stored = sqlx::query_scalar("SELECT plan_revision FROM factory_work_plan_admissions WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3")
            .bind(org).bind(project).bind(item).fetch_one(connection).await?;
        return Ok(Some(stored));
    }
    Ok(None)
}
