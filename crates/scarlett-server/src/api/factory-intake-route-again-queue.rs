use chrono::{DateTime, TimeDelta, Utc};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};

use super::factory_intake_route_again::{LOCAL, Placement};

const PREFIX: &str = "intake-route-again:";
const ACTOR: &str = "factory-intake-route-again";
pub(super) const DISPATCHER: &str = "factory-rule-dispatcher";

pub(super) async fn enqueue(
    connection: &mut PgConnection,
    project: &str,
    decision: &str,
    arrival: &Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH attempt AS (
            SELECT $5::text || $3::text || ':' || gen_random_uuid()::text AS identity,
                date_trunc('milliseconds', statement_timestamp()) AS at
         ), payload AS (
            SELECT identity, at, jsonb_set($4::jsonb, '{idempotencyKey}', to_jsonb(identity)) AS decision
            FROM attempt
         ), ingress AS (
            INSERT INTO factory_rule_ingress (id, org_id, factory_project_id, identity, result, created_at)
            SELECT gen_random_uuid(), $1, $2, identity, jsonb_build_object(
                'status', 'accepted', 'itemId', NULL, 'revision', NULL, 'code', NULL,
                'reason', NULL, 'decisions', jsonb_build_array(decision)), at FROM payload
            RETURNING id
         ), evaluation AS (
            INSERT INTO factory_rule_evaluations (id, ingress_id, created_at)
            SELECT gen_random_uuid(), id::text, at FROM ingress CROSS JOIN payload RETURNING id
         )
         INSERT INTO factory_deferred_decisions (
            id, org_id, factory_project_id, evaluation_id, work_item_id, source_key, idempotency_key,
            causal_chain, actor, decision, status, attempts, delivery_generation, failure_occurrence,
            available_at, created_at, updated_at)
         SELECT gen_random_uuid(), $1, $2, id::text, NULL, decision->>'sourceKey', identity,
            '[]'::jsonb, jsonb_build_object('type', 'system', 'id', $6::text), decision,
            'pending', 0, 0, 0, at, at, at FROM evaluation CROSS JOIN payload",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(decision)
    .bind(arrival)
    .bind(PREFIX)
    .bind(ACTOR)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
pub(super) struct Receipt {
    pub(super) id: String,
    pub(super) project: String,
    pub(super) attempt: String,
    pub(super) decision: Value,
    pub(super) created: DateTime<Utc>,
}

pub(super) struct Cursor {
    created: DateTime<Utc>,
    id: String,
}

pub(super) fn cursor(receipt: Receipt) -> Cursor {
    Cursor {
        created: receipt.created,
        id: receipt.id,
    }
}

pub(super) struct Claim {
    pub(super) owner: String,
    pub(super) generation: i64,
}

pub(super) async fn ready(
    pool: &PgPool,
    after: Option<&Cursor>,
    now: DateTime<Utc>,
) -> Result<Vec<Receipt>, sqlx::Error> {
    sqlx::query_as(
        "SELECT d.id::text, d.factory_project_id AS project, d.idempotency_key AS attempt,
                 d.decision, d.created_at AS created FROM factory_deferred_decisions d
         JOIN factory_rule_evaluations e ON e.id::text = d.evaluation_id
         JOIN factory_rule_ingress i ON i.id::text = e.ingress_id AND i.org_id = d.org_id
            AND i.factory_project_id = d.factory_project_id AND i.identity = d.idempotency_key
         WHERE d.org_id = $1 AND starts_with(d.idempotency_key, $2)
            AND d.actor = jsonb_build_object('type', 'system', 'id', $3::text)
            AND d.work_item_id IS NULL AND d.causal_chain = '[]'::jsonb
            AND d.decision->>'type' = 'upsertLinkedWorkItem' AND d.decision->>'idempotencyKey' = i.identity
            AND i.result->>'status' = 'accepted' AND i.result->'decisions' = jsonb_build_array(d.decision)
            AND ((d.status IN ('pending', 'retry') AND d.available_at <= $4)
              OR (d.status = 'leased' AND coalesce(d.lease_expires_at, 'epoch') <= $4))
            AND ($5::timestamptz IS NULL OR (d.created_at, d.id) > ($5, $6::text::uuid))
         ORDER BY d.created_at, d.id LIMIT 16",
    )
    .bind(LOCAL)
    .bind(PREFIX)
    .bind(ACTOR)
    .bind(now)
    .bind(after.map(|cursor| cursor.created))
    .bind(after.map(|cursor| cursor.id.as_str()))
    .fetch_all(pool)
    .await
}

pub(super) async fn claim(
    connection: &mut PgConnection,
    receipt: &Receipt,
    now: DateTime<Utc>,
) -> Result<Option<Claim>, sqlx::Error> {
    let claimed: Option<(String, i64)> = sqlx::query_as(
        "WITH available AS (
            SELECT id FROM factory_deferred_decisions WHERE id = $1::text::uuid
                AND org_id = $2 AND factory_project_id = $3 AND idempotency_key = $4
                AND decision = $5
                AND ((status IN ('pending', 'retry') AND available_at <= $6)
                  OR (status = 'leased' AND coalesce(lease_expires_at, 'epoch') <= $6))
            FOR UPDATE SKIP LOCKED
         ) UPDATE factory_deferred_decisions d SET status = 'leased', attempts = d.attempts + 1,
            claim_generation = d.claim_generation + 1,
            lease_owner = $7::text || ':' || (d.attempts + 1)::text || ':' || d.delivery_generation::text
                || ':' || (d.claim_generation + 1)::text || ':' || gen_random_uuid()::text,
            lease_expires_at = $9, last_error = NULL, failure_code = NULL, updated_at = $8
         FROM available a WHERE d.id = a.id RETURNING d.lease_owner, d.claim_generation",
    )
    .bind(&receipt.id)
    .bind(LOCAL)
    .bind(&receipt.project)
    .bind(&receipt.attempt)
    .bind(&receipt.decision)
    .bind(now)
    .bind(DISPATCHER)
    .bind(now)
    .bind(now + TimeDelta::seconds(30))
    .fetch_optional(connection)
    .await?;
    Ok(claimed.map(|(owner, generation)| Claim { owner, generation }))
}

pub(super) async fn complete(
    connection: &mut PgConnection,
    receipt: &Receipt,
    claim: &Claim,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        "UPDATE factory_deferred_decisions SET status = 'succeeded', lease_owner = NULL,
            lease_expires_at = NULL, completed_at = $4, updated_at = $4
         WHERE id = $1::text::uuid AND lease_owner = $2 AND claim_generation = $3
            AND status = 'leased' RETURNING id::text",
    )
    .bind(&receipt.id)
    .bind(&claim.owner)
    .bind(claim.generation)
    .bind(now)
    .fetch_one(connection)
    .await?;
    Ok(())
}

pub(super) async fn record_history(
    connection: &mut PgConnection,
    receipt: &Receipt,
    arrival: &Value,
    resolution: Result<&Placement, &str>,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    history(
        connection,
        LOCAL,
        &receipt.project,
        arrival,
        "intake-order",
        resolution,
        now,
    )
    .await
}

pub(super) async fn history(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    arrival: &Value,
    evaluator: &str,
    resolution: Result<&Placement, &str>,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let (kind, board, route, reason) = match resolution {
        Ok(placement) => (
            "placed",
            Some(&placement.board),
            Some(&placement.route),
            None,
        ),
        Err(reason) => ("not_routed", None, None, Some(reason)),
    };
    sqlx::query(
        "INSERT INTO factory_intake_decisions (id, org_id, factory_project_id, idempotency_key,
            outcome, evaluator, board_key, route_id, reason, source_key, title, url, arrival, decided_at)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $10, $5, $6, $7,
            $8::jsonb->>'sourceKey', $8::jsonb->>'title', $8::jsonb->>'url',
            CASE WHEN $4 = 'not_routed' THEN $8::jsonb END, $9)
         ON CONFLICT (org_id, factory_project_id, idempotency_key) DO UPDATE SET
            outcome = EXCLUDED.outcome, evaluator = EXCLUDED.evaluator, board_key = EXCLUDED.board_key,
            route_id = EXCLUDED.route_id, reason = EXCLUDED.reason, source_key = EXCLUDED.source_key,
            title = EXCLUDED.title, url = EXCLUDED.url, arrival = EXCLUDED.arrival,
            decided_at = EXCLUDED.decided_at, resolved_at = NULL, resolved_by = NULL",
    )
    .bind(org)
    .bind(project)
    .bind(arrival.get("idempotencyKey").and_then(Value::as_str))
    .bind(kind)
    .bind(board)
    .bind(route)
    .bind(reason)
    .bind(arrival)
    .bind(now)
    .bind(evaluator)
    .execute(connection)
    .await?;
    Ok(())
}

pub(super) async fn resolve_source(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    source: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE factory_intake_decisions SET resolved_at = $4, resolved_by = $5
         WHERE org_id = $1 AND factory_project_id = $2 AND source_key = $3
            AND outcome = 'not_routed' AND resolved_at IS NULL",
    )
    .bind(org)
    .bind(project)
    .bind(source)
    .bind(now)
    .bind(DISPATCHER)
    .execute(connection)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use replay_db_rs::{ReplayDb, ToolPaths};
    use serde_json::json;
    use sqlx::postgres::PgPoolOptions;
    use std::error::Error;

    #[tokio::test]
    async fn reclaimed_route_rejects_stale_owner_and_generation_completions()
    -> Result<(), Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect(&db.url())
            .await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;

        let mut connection = pool.acquire().await?;
        enqueue(
            &mut connection,
            "bb193bc0-e112-4f28-88a0-bd904be90aa8",
            "upsertLinkedWorkItem",
            &json!({"type":"upsertLinkedWorkItem","sourceKey":"issue:route-token","title":"Route token"}),
        )
        .await?;
        let cutoff = DateTime::parse_from_rfc3339("2035-01-01T00:00:00Z")?.with_timezone(&Utc);
        let receipt = ready(&pool, None, cutoff)
            .await?
            .into_iter()
            .next()
            .ok_or("enqueued route was not ready")?;
        let original = claim(&mut connection, &receipt, cutoff)
            .await?
            .ok_or("first claim was not acquired")?;
        let reclaimed = claim(&mut connection, &receipt, cutoff + TimeDelta::seconds(31))
            .await?
            .ok_or("expired route was not reclaimed")?;
        assert_ne!(original.owner, reclaimed.owner);
        assert_eq!(reclaimed.generation, original.generation + 1);

        let stale_owner = Claim {
            owner: original.owner,
            generation: reclaimed.generation,
        };
        assert!(matches!(
            complete(
                &mut connection,
                &receipt,
                &stale_owner,
                cutoff + TimeDelta::seconds(32)
            )
            .await,
            Err(sqlx::Error::RowNotFound)
        ));
        let wrong_generation = Claim {
            owner: reclaimed.owner.clone(),
            generation: original.generation,
        };
        assert!(matches!(
            complete(
                &mut connection,
                &receipt,
                &wrong_generation,
                cutoff + TimeDelta::seconds(32)
            )
            .await,
            Err(sqlx::Error::RowNotFound)
        ));

        let (status, owner, generation): (String, Option<String>, i64) = sqlx::query_as(
            "SELECT status, lease_owner, claim_generation FROM factory_deferred_decisions WHERE id = $1::uuid",
        )
        .bind(&receipt.id)
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(status, "leased");
        assert_eq!(owner.as_deref(), Some(reclaimed.owner.as_str()));
        assert_eq!(generation, reclaimed.generation);

        complete(
            &mut connection,
            &receipt,
            &reclaimed,
            cutoff + TimeDelta::seconds(33),
        )
        .await?;
        let (status, owner): (String, Option<String>) = sqlx::query_as(
            "SELECT status, lease_owner FROM factory_deferred_decisions WHERE id = $1::uuid",
        )
        .bind(&receipt.id)
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(status, "succeeded");
        assert_eq!(owner, None);
        drop(connection);
        pool.close().await;
        db.stop().await?;
        Ok(())
    }
}
