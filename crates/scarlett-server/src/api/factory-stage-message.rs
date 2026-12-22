use chrono::Utc;
use sqlx::PgPool;

use super::Feed;

const SETTLE: &str = "WITH candidate AS (
    SELECT d.id, d.claim_generation FROM factory_deferred_decisions d
    JOIN factory_rule_evaluations e ON e.id::text = d.evaluation_id
    JOIN factory_rule_ingress i ON i.id::text = e.ingress_id
        AND i.org_id = d.org_id AND i.factory_project_id = d.factory_project_id
    JOIN factory_board_items b ON b.id::text = d.work_item_id
        AND b.org_id = d.org_id AND b.factory_project_id = d.factory_project_id
    JOIN factory_projects p ON p.id::text = d.factory_project_id AND p.org_id = d.org_id
    WHERE d.org_id = 'local' AND i.identity LIKE 'human:local:%'
      AND ((d.status IN ('pending', 'retry') AND date_trunc('milliseconds', d.available_at) <= $1::timestamptz)
        OR (d.status = 'leased' AND date_trunc('milliseconds', coalesce(d.lease_expires_at, 'epoch')) <= $1))
      AND d.decision = jsonb_build_object('type', 'sendMessage', 'priority', 'urgent',
          'idleBehavior', 'wake', 'idempotencyKey', d.idempotency_key, 'message', d.decision->'message')
      AND jsonb_typeof(d.decision->'message') = 'string'
      AND d.actor IS NULL AND d.causal_chain = '[]'::jsonb
      AND i.result->>'status' = 'accepted' AND i.result->>'itemId' = d.work_item_id
      AND d.idempotency_key = 'factory-stage:' || (i.result->>'transitionId')
      AND i.result->'decisions' = jsonb_build_array(d.decision)
      AND left(d.decision->>'message', length('This work was moved from the ')) = 'This work was moved from the '
      AND (right(d.decision->>'message', length(' stage to the ' || (i.result->>'stage') || ' stage.'))
          = ' stage to the ' || (i.result->>'stage') || ' stage.'
        OR (strpos(d.decision->>'message', ' stage on the ') > 0
          AND strpos(d.decision->>'message', ' board to the ' || (i.result->>'stage') || ' stage on the ') > 0
          AND right(d.decision->>'message', length(' board.')) = ' board.'))
      AND NOT EXISTS (SELECT 1 FROM factory_run_bindings rb WHERE rb.org_id = d.org_id
          AND rb.factory_project_id = d.factory_project_id AND rb.work_item_id = d.work_item_id
          AND rb.status = 'active')
    ORDER BY d.created_at, d.id LIMIT 1 FOR UPDATE OF d SKIP LOCKED
) UPDATE factory_deferred_decisions d
    SET status = 'succeeded', attempts = d.attempts + 1, claim_generation = d.claim_generation + 1,
        lease_owner = NULL, lease_expires_at = NULL,
        completed_at = date_trunc('milliseconds', $1::timestamptz),
        updated_at = date_trunc('milliseconds', $1::timestamptz)
    FROM candidate c
    WHERE d.id = c.id AND d.claim_generation = c.claim_generation
    RETURNING d.id::text, d.factory_project_id";

pub(super) async fn step(pool: &PgPool, feed: &Feed) -> Result<u64, String> {
    let project = settle_one(pool).await.map_err(|error| error.to_string())?;
    if let Some(project) = project {
        feed.touch(&project);
        Ok(1)
    } else {
        Ok(0)
    }
}

async fn settle_one(pool: &PgPool) -> Result<Option<String>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *tx)
        .await?;
    let project: Option<(String, String)> = sqlx::query_as(SETTLE)
        .bind(Utc::now())
        .fetch_optional(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(project.map(|(_, project)| project))
}

#[cfg(test)]
mod tests {
    use super::settle_one;
    use chrono::{DateTime, Utc};
    use replay_db_rs::{ReplayDb, ToolPaths};
    use serde_json::json;
    use sqlx::PgPool;
    use std::error::Error;

    const PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
    const ITEM: &str = "a1000000-0000-4000-8000-000000000002";
    const ELIGIBLE: &str = "a1000000-0000-4000-8000-000000000003";
    const TERMINAL: &str = "a1000000-0000-4000-8000-000000000004";
    const INELIGIBLE: &str = "a1000000-0000-4000-8000-000000000005";

    type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;
    type DecisionState = (
        String,
        i32,
        i64,
        i32,
        Option<String>,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
        DateTime<Utc>,
    );

    async fn seed_decision(
        pool: &PgPool,
        id: &str,
        ingress_id: &str,
        evaluation_id: &str,
        transition_id: &str,
        status: &str,
        attempts: i32,
        claim_generation: i64,
        actor: Option<serde_json::Value>,
    ) -> Result<(), sqlx::Error> {
        let identity = format!("human:local:{transition_id}");
        let idempotency_key = format!("factory-stage:{transition_id}");
        let decision = json!({
            "type": "sendMessage",
            "priority": "urgent",
            "idleBehavior": "wake",
            "idempotencyKey": idempotency_key,
            "message": "This work was moved from the planning stage to the execute stage."
        });
        let result = json!({
            "status": "accepted",
            "transitionId": transition_id,
            "itemId": ITEM,
            "stage": "execute",
            "decisions": [decision]
        });
        sqlx::query(
            "INSERT INTO factory_rule_ingress (id, org_id, factory_project_id, identity, result, created_at)
             VALUES ($1::uuid, 'local', $2, $3, $4, '2000-01-01T00:00:00Z')",
        )
        .bind(ingress_id)
        .bind(PROJECT)
        .bind(&identity)
        .bind(result)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_rule_evaluations (id, ingress_id, created_at)
             VALUES ($1::uuid, $2, '2000-01-01T00:00:00Z')",
        )
        .bind(evaluation_id)
        .bind(ingress_id)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_deferred_decisions (
                id, org_id, factory_project_id, evaluation_id, work_item_id,
                idempotency_key, causal_chain, actor, decision, status, attempts,
                claim_generation, available_at, created_at, updated_at)
             VALUES ($1::uuid, 'local', $2, $3, $4, $5, '[]'::jsonb, $6, $7, $8, $9,
                $10, '2000-01-01T00:00:00Z', '2000-01-01T00:00:00Z', '2000-01-01T00:00:00Z')",
        )
        .bind(id)
        .bind(PROJECT)
        .bind(evaluation_id)
        .bind(ITEM)
        .bind(idempotency_key)
        .bind(actor)
        .bind(decision)
        .bind(status)
        .bind(attempts)
        .bind(claim_generation)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn state(pool: &PgPool, id: &str) -> Result<DecisionState, sqlx::Error> {
        sqlx::query_as(
            "SELECT status, attempts, claim_generation, delivery_generation, lease_owner,
                    lease_expires_at, completed_at, updated_at
             FROM factory_deferred_decisions WHERE id = $1::uuid",
        )
        .bind(id)
        .fetch_one(pool)
        .await
    }

    #[tokio::test]
    async fn settles_only_eligible_stage_message_once_even_after_retry() -> TestResult {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        sqlx::query(
            "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
             VALUES ($1::uuid, 'local', 'test', 'Stage settle test', '2000-01-01T00:00:00Z', '2000-01-01T00:00:00Z')",
        )
        .bind(PROJECT)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id,
                board, stages, stage_history, sessions, created_by, created_at, updated_at)
             VALUES ($1::uuid, 'local', $2, 'work-item', 'work', '[\"execute\"]', '[]', '{}',
                'test', '2000-01-01T00:00:00Z', '2000-01-01T00:00:00Z')",
        )
        .bind(ITEM)
        .bind(PROJECT)
        .execute(&pool)
        .await?;

        seed_decision(
            &pool,
            ELIGIBLE,
            "a1000000-0000-4000-8000-000000000011",
            "a1000000-0000-4000-8000-000000000021",
            "a1000000-0000-4000-8000-000000000031",
            "pending",
            4,
            8,
            None,
        )
        .await?;
        seed_decision(
            &pool,
            TERMINAL,
            "a1000000-0000-4000-8000-000000000012",
            "a1000000-0000-4000-8000-000000000022",
            "a1000000-0000-4000-8000-000000000032",
            "succeeded",
            6,
            12,
            None,
        )
        .await?;
        seed_decision(
            &pool,
            INELIGIBLE,
            "a1000000-0000-4000-8000-000000000013",
            "a1000000-0000-4000-8000-000000000023",
            "a1000000-0000-4000-8000-000000000033",
            "pending",
            2,
            3,
            Some(json!({"type":"human", "id":"local"})),
        )
        .await?;

        assert_eq!(settle_one(&pool).await?.as_deref(), Some(PROJECT));
        let settled = state(&pool, ELIGIBLE).await?;
        assert_eq!(settled.0, "succeeded");
        assert_eq!(settled.1, 5);
        assert_eq!(settled.2, 9);
        assert_eq!(settled.3, 0);
        assert_eq!(settled.4, None);
        assert_eq!(settled.5, None);
        assert_eq!(settled.6, Some(settled.7.clone()));

        let seeded_at = DateTime::parse_from_rfc3339("2000-01-01T00:00:00Z")?.with_timezone(&Utc);
        let terminal = state(&pool, TERMINAL).await?;
        assert_eq!(
            terminal,
            (
                "succeeded".into(),
                6,
                12,
                0,
                None,
                None,
                None,
                seeded_at.clone()
            )
        );
        let ineligible = state(&pool, INELIGIBLE).await?;
        assert_eq!(
            ineligible,
            ("pending".into(), 2, 3, 0, None, None, None, seeded_at)
        );

        assert_eq!(settle_one(&pool).await?, None);
        assert_eq!(state(&pool, ELIGIBLE).await?, settled);
        assert_eq!(state(&pool, TERMINAL).await?, terminal);
        assert_eq!(state(&pool, INELIGIBLE).await?, ineligible);
        Ok(())
    }
}
