use chrono::{DateTime, Utc};
pub use scarlett_types::FlowItem;
use scarlett_types::PlanType;
use serde_json::{Map, Value};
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
    let path = std::env::var_os(crate::goals::GOALS_FILE_ENV);
    insert_with_goals(connection, entry, path.as_deref().map(std::path::Path::new)).await
}

async fn insert_with_goals(
    connection: &mut PgConnection,
    entry: Decision<'_>,
    goals: Option<&std::path::Path>,
) -> Result<String, sqlx::Error> {
    let is_start = entry.decision.get("type").and_then(Value::as_str) == Some("invokeSkill")
        && entry.decision.get("role").and_then(Value::as_str) == Some("work")
        && !entry.completed;
    let revision = if is_start {
        match entry.work_item {
            Some(item) => admit_with_goals(connection, entry.org, entry.project, item, goals).await?,
            None => None,
        }
    } else {
        None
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

pub fn classify_filing(tags: &mut Map<String, Value>, default_flow: FlowItem) {
    if tags.get("flowItem").and_then(Value::as_str).and_then(|value| value.parse::<FlowItem>().ok()).is_none() {
        tags.insert("flowItem".into(), Value::String(default_flow.to_string()));
    }
    if tags.get("planType").and_then(Value::as_str).and_then(|value| value.parse::<PlanType>().ok()).is_none() {
        tags.insert("planType".into(), Value::String(PlanType::Unplanned.to_string()));
    }
}

pub async fn admit(connection: &mut PgConnection, org: &str, project: &str, item: &str) -> Result<Option<String>, sqlx::Error> {
    let path = std::env::var_os(crate::goals::GOALS_FILE_ENV);
    admit_with_goals(connection, org, project, item, path.as_deref().map(std::path::Path::new)).await
}

async fn admit_with_goals(connection: &mut PgConnection, org: &str, project: &str, item: &str, goals: Option<&std::path::Path>) -> Result<Option<String>, sqlx::Error> {
    let card: Option<(String, Option<Value>)> = sqlx::query_as(
        "SELECT id::text, metadata FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2
         AND (id::text=$3 OR work_item_id=$3) ORDER BY (id::text=$3) DESC, id LIMIT 1 FOR SHARE",
    ).bind(org).bind(project).bind(item).fetch_optional(&mut *connection).await?;
    let Some((card, metadata)) = card else { return Ok(None); };
    let item = card.as_str();
    if metadata.as_ref().is_some_and(|m| m["closeReason"] == "canceled-by-design") { return Ok(None); }
    if crate::pg::planning_deferrals::blocks_claim(connection, org, project, item).await? {
        return Ok(None);
    }
    if metadata.as_ref().is_some_and(|m| m["planType"] == "planned") {
        match goals {
            Some(path) if !crate::goals::roadmap::approved(connection,org,project,item,path).await? => return Ok(None),
            None if metadata.as_ref().is_some_and(|m| m.get("roadmapId").is_some()) => return Ok(None),
            _ => (),
        }
    }
    let prior: Option<String> = sqlx::query_scalar("SELECT plan_revision FROM factory_work_plan_admissions WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3")
        .bind(org).bind(project).bind(item).fetch_optional(&mut *connection).await?;
    if prior.is_some() { return Ok(prior); }
    let Some(tags) = metadata.as_ref() else { return Ok(None); };
    if let Some(goal) = tags.get("objectiveId").and_then(Value::as_str)
        && crate::pg::cost_goal_budget::admission_paused(connection, org, project, goal).await?
    {
        return Ok(None);
    }
    let flow = tags.get("flowItem").and_then(Value::as_str).and_then(|value| value.parse::<FlowItem>().ok());
    if matches!(flow, None | Some(FlowItem::Triage))
        || !matches!(tags.get("planType").and_then(Value::as_str).and_then(|value| value.parse::<PlanType>().ok()), Some(PlanType::Planned | PlanType::Unplanned)) {
        return Ok(None);
    }
    let revision = match goals {
        None => Some("unconfigured".to_owned()),
        Some(path) => crate::goals::work_plan_revision(path, project, tags).await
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

#[cfg(test)]
mod tests {
    use super::{Decision, insert_with_goals};
    use serde_json::json;
    use sqlx::PgPool;

    #[sqlx::test(migrations = false)]
    #[ignore = "needs DATABASE_URL"]
    async fn admission_requires_a_scoped_hypothesis_and_records_only_the_valid_plan(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
        sqlx::raw_sql("CREATE TABLE factory_board_items (id uuid PRIMARY KEY, org_id text, factory_project_id text, work_item_id text, metadata jsonb);
            CREATE TABLE factory_deferred_decisions (
                id uuid PRIMARY KEY, org_id text, factory_project_id text, evaluation_id text,
                work_item_id text, source_key text, idempotency_key text, causal_chain jsonb, actor jsonb,
                decision jsonb, status text, attempts integer, delivery_generation integer, failure_occurrence integer,
                available_at timestamptz, completed_at timestamptz, created_at timestamptz, updated_at timestamptz,
                last_error text);
            INSERT INTO factory_board_items VALUES (gen_random_uuid(),'org','project','item',NULL);")
            .execute(&pool).await?;
        for migration in [include_str!("../../../../migrations/0556-work-plan-admission.sql"), include_str!("../../../../migrations/0567-planning-deferrals.sql")] {
            sqlx::raw_sql(migration).execute(&pool).await?;
        }
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("goals.json");
        let objective = |id: &str, project: &str, key: &str| json!({
            "id":id, "factory_project_id":project, "title":"Delivery", "domain":"core",
            "since":"2025-01-01T00:00:00Z",
            "key_results":[{"id":key,"metric":"run_success","target_percent":90}]
        });
        std::fs::write(&path, json!({"objectives":[objective("delivery", "project", "speed"), objective("foreign", "other", "foreign-speed")]}).to_string())?;
        let valid = json!({"flowItem":"feature","planType":"planned","objectiveId":"delivery","keyResultId":"speed",
            "hypothesis":"Fixing queue delay moves success from 80% toward 90% by five points","expectedDelta":5.0});
        for (identity, field, value) in [
            ("missing-objective", "objectiveId", serde_json::Value::Null),
            ("missing-hypothesis", "hypothesis", json!(" ")),
            ("wrong-criterion", "keyResultId", json!("foreign-speed")),
            ("wrong-objective", "objectiveId", json!("foreign")),
            ("no-movement", "expectedDelta", json!(0.0)),
        ] {
            let mut tags = valid.clone();
            tags[field] = value;
            assert_eq!(store_started_decision(&pool, &path, identity, &tags).await?, ("failed".into(), None));
        }
        let admitted: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_work_plan_admissions").fetch_one(&pool).await?;
        assert_eq!(admitted, 0);
        let (status, revision) = store_started_decision(&pool, &path, "start", &valid).await?;
        assert_eq!(status, "pending");
        assert!(revision.as_deref().is_some_and(|value| value.len() == 64));
        std::fs::write(&path, "{\"objectives\":[]}")?;
        let inherited = store_started_decision(&pool, &path, "next-stage", &json!(null)).await?;
        assert_eq!(inherited, ("pending".into(), revision));
        Ok(())
    }

    async fn store_started_decision(
        pool: &PgPool,
        path: &std::path::Path,
        identity: &str,
        metadata: &serde_json::Value,
    ) -> sqlx::Result<(String, Option<String>)> {
        let mut tx = pool.begin().await?;
        sqlx::query("UPDATE factory_board_items SET metadata=$1 WHERE work_item_id='item'")
            .bind(metadata).execute(&mut *tx).await?;
        let id = insert_with_goals(&mut tx, Decision {
            org: "org", project: "project", evaluation: "evaluation", work_item: Some("item"),
            identity, source: None, chain: &json!([]), actor: None,
            decision: &json!({"type":"invokeSkill","role":"work","skillName":"factory-plan"}),
            status: "pending", now: chrono::Utc::now(), completed: false,
        }, Some(path)).await?;
        tx.commit().await?;
        sqlx::query_as("SELECT status, plan_revision FROM factory_deferred_decisions WHERE id=$1::uuid")
            .bind(id).fetch_one(pool).await
    }
}
