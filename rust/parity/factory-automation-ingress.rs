//! Native persistence for Factory automation-run requests.

use chrono::{SubsecRound as _, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, types::Json};

pub(super) enum Enqueue {
    Missing,
    Stale,
    Committed,
    Replayed(Value),
}

pub(super) async fn enqueue(
    pool: &PgPool,
    org: &str,
    project: &str,
    card: &str,
    expected_revision: i64,
    identity: &str,
    decision: &Value,
) -> Result<Enqueue, sqlx::Error> {
    let mut tx = pool.begin().await?;
    if let Some(prior) = prior_result(&mut tx, org, project, identity).await? {
        tx.commit().await?;
        return Ok(Enqueue::Replayed(prior));
    }

    // Dry-run reads the revision from the legacy work_items table (Cards.findOne).
    let legacy = std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run");
    let revision: Option<i64> = sqlx::query_scalar(if legacy {
        "SELECT revision::bigint FROM work_items WHERE id = $1::uuid \
         AND org_id = $2 AND factory_project_id = $3 FOR SHARE"
    } else {
        "SELECT revision::bigint FROM factory_board_items WHERE id = $1::uuid \
         AND org_id = $2 AND factory_project_id = $3 FOR SHARE"
    })
    .bind(card)
    .bind(org)
    .bind(project)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(revision) = revision else {
        tx.commit().await?;
        return Ok(Enqueue::Missing);
    };
    if revision != expected_revision {
        tx.commit().await?;
        return Ok(Enqueue::Stale);
    }

    let now = Utc::now().trunc_subsecs(3);
    let result = json!({
        "status": "accepted",
        "itemId": card,
        "revision": revision,
        "code": null,
        "reason": null,
        "decisions": [decision]
    });
    let ingress_id: Option<String> = sqlx::query_scalar(
        "INSERT INTO factory_rule_ingress \
         (id, org_id, factory_project_id, identity, result, created_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5) \
         ON CONFLICT (org_id, factory_project_id, identity) DO NOTHING \
         RETURNING id::text",
    )
    .bind(org)
    .bind(project)
    .bind(identity)
    .bind(Json(&result))
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(ingress_id) = ingress_id else {
        let replay = prior_result(&mut tx, org, project, identity)
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        tx.commit().await?;
        return Ok(Enqueue::Replayed(replay));
    };

    let evaluation_id: String = sqlx::query_scalar(
        "INSERT INTO factory_rule_evaluations (id, ingress_id, created_at) \
         VALUES (gen_random_uuid(), $1, $2) RETURNING id::text",
    )
    .bind(&ingress_id)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO factory_deferred_decisions \
         (id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, source_key, \
          causal_chain, actor, decision, status, attempts, failure_occurrence, delivery_generation, \
          available_at, lease_owner, lease_expires_at, last_error, failure_code, approved_at, \
          approved_by, completed_at, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, NULL, '[]'::jsonb, \
          '{\"type\":\"system\",\"id\":\"factory-external-orchestrator\"}'::jsonb, \
          $6, 'pending', 0, 0, 0, $7, NULL, NULL, NULL, NULL, NULL, NULL, NULL, $7, $7)",
    )
    .bind(org)
    .bind(project)
    .bind(&evaluation_id)
    .bind(card)
    .bind(identity)
    .bind(Json(decision))
    .bind(now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Enqueue::Committed)
}

async fn prior_result(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org: &str,
    project: &str,
    identity: &str,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT result FROM factory_rule_ingress \
         WHERE org_id = $1 AND factory_project_id = $2 AND identity = $3",
    )
    .bind(org)
    .bind(project)
    .bind(identity)
    .fetch_optional(&mut **tx)
    .await
}
