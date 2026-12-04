//! Drain only the interactive stage messages that have no live delivery target.

use std::time::Duration;

use chrono::{TimeDelta, Utc};
use sqlx::PgPool;
use tokio::sync::Notify;
use tokio::time::{MissedTickBehavior, interval};

use super::Feed;

// The receipt, not merely a similar decision type or key, proves the message came from a human
// transition. No active binding is the original no-target branch of dispatcher #messageBinding.
const CLAIM: &str = "WITH candidate AS (
    SELECT d.id FROM factory_deferred_decisions d
    JOIN factory_rule_evaluations e ON e.id::text = d.evaluation_id
    JOIN factory_rule_ingress i ON i.id::text = e.ingress_id
        AND i.org_id = d.org_id AND i.factory_project_id = d.factory_project_id
    JOIN factory_board_items b ON b.id::text = d.work_item_id
        AND b.org_id = d.org_id AND b.factory_project_id = d.factory_project_id
    JOIN factory_projects p ON p.id::text = d.factory_project_id AND p.org_id = d.org_id
    WHERE d.org_id = 'local' AND i.identity LIKE 'human:local:%'
      AND ((d.status IN ('pending', 'retry') AND date_trunc('milliseconds', d.available_at) <= $2::timestamptz)
        OR (d.status = 'leased' AND date_trunc('milliseconds', coalesce(d.lease_expires_at, 'epoch')) <= $2))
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
    SET status = 'leased', attempts = d.attempts + 1, lease_owner = $1,
        lease_expires_at = date_trunc('milliseconds', $3::timestamptz),
        updated_at = date_trunc('milliseconds', $2), last_error = NULL, failure_code = NULL
    FROM candidate c WHERE d.id = c.id RETURNING d.id::text, d.factory_project_id";

const COMPLETE: &str = "UPDATE factory_deferred_decisions SET status = 'succeeded',
    lease_owner = NULL, lease_expires_at = NULL,
    completed_at = date_trunc('milliseconds', $3::timestamptz), updated_at = date_trunc('milliseconds', $3)
    WHERE id = $1::uuid AND lease_owner = $2 AND status = 'leased'";

pub(crate) async fn run(pool: &PgPool, feed: &Feed, wake: &Notify) {
    let owner = loop {
        match sqlx::query_scalar::<_, String>(
            "SELECT 'factory-dispatcher:' || gen_random_uuid()::text",
        )
        .fetch_one(pool)
        .await
        {
            Ok(owner) => break owner,
            Err(error) => {
                eprintln!("Native stage message worker could not start: {error}");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    };
    let mut retry = interval(Duration::from_secs(1));
    retry.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = wake.notified() => {},
            _ = retry.tick() => {},
        }
        loop {
            match dispatch_one(pool, &owner).await {
                Ok(Some(project)) => feed.touch(&project),
                Ok(None) => break,
                Err(error) => {
                    eprintln!("Native stage message dispatch failed: {error}");
                    break;
                }
            }
        }
    }
}

async fn dispatch_one(pool: &PgPool, owner: &str) -> Result<Option<String>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    // No external calls take place after the recipient check. Keep the claim and fenced
    // completion in the same transaction so shutdown cannot leave a partial attempt.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *tx)
        .await?;
    let now = Utc::now();
    let claim: Option<(String, String)> = sqlx::query_as(CLAIM)
        .bind(owner)
        .bind(now)
        .bind(now + TimeDelta::seconds(30))
        .fetch_optional(&mut *tx)
        .await?;
    if let Some((id, _)) = &claim {
        sqlx::query(COMPLETE)
            .bind(id)
            .bind(owner)
            .bind(Utc::now())
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(claim.map(|(_, project)| project))
}
