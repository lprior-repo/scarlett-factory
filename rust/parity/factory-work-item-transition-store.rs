//! Transactional ledger for a local, source-less card on one custom board: SQL only. The stage
//! decision lives in `factory-work-item-transition-policy.rs`.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool};

use super::factory_work_item_transition_policy::{self as policy, Card, Clock, Decision, Move};

const INGRESS_CONSTRAINT: &str = "factory_rule_ingress_tenant_identity_unique";
const RECEIPT: &str = "SELECT result FROM factory_rule_ingress
    WHERE org_id = $1 AND factory_project_id = $2 AND identity = $3";

macro_rules! card_query {
    ($columns:literal $(, $lock:literal)?) => {
        concat!("SELECT ", $columns, "
         FROM factory_board_items b JOIN factory_work_items w ON w.id::text = b.work_item_id
              AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id
         WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id = $3::uuid AND b.board = $4
           AND NOT EXISTS (SELECT 1 FROM factory_work_item_sources s WHERE s.org_id = b.org_id
               AND s.factory_project_id = b.factory_project_id AND s.work_item_id = b.work_item_id)
           AND NOT EXISTS (SELECT 1 FROM factory_run_bindings rb WHERE rb.org_id = b.org_id
               AND rb.factory_project_id = b.factory_project_id AND rb.work_item_id = b.id::text
               AND rb.status = 'active')
           AND NOT EXISTS (SELECT 1 FROM factory_work_item_subscriptions s WHERE s.org_id = b.org_id
               AND s.work_item_id = b.id::text)
           AND NOT coalesce(b.metadata ? 'phaseGoal', false)", $($lock)?)
    };
}

#[derive(FromRow)]
struct Row {
    id: String,
    stages: Value,
    #[sqlx(json)]
    stage_history: Vec<Value>,
    revision: i32,
    armed: bool,
}

impl From<Row> for Card {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            stages: row.stages,
            stage_history: row.stage_history,
            revision: row.revision,
            armed: row.armed,
        }
    }
}

pub(super) enum Outcome {
    OutsideContract,
    Replay(Value),
    Evaluated {
        result: Value,
        from: String,
        title: String,
        changed: bool,
        queued: bool,
    },
}

pub(super) async fn replay(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    ingress: &str,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(RECEIPT)
        .bind(org)
        .bind(project)
        .bind(ingress)
        .fetch_optional(connection)
        .await
}

pub(super) async fn commit(
    pool: &PgPool,
    request: &Move<'_>,
    allows: impl Fn(&str) -> bool,
) -> Result<Outcome, sqlx::Error> {
    match commit_once(pool, request, &allows).await {
        Err(failure @ sqlx::Error::Database(_))
            if failure
                .as_database_error()
                .and_then(sqlx::error::DatabaseError::constraint)
                == Some(INGRESS_CONSTRAINT) =>
        {
            // A different card or a same-phase move may have won the request key.
            replay(
                &mut *pool.acquire().await?,
                request.org,
                request.project,
                request.ingress,
            )
            .await?
            .map(Outcome::Replay)
            .ok_or(failure)
        }
        result => result,
    }
}

async fn commit_once(
    pool: &PgPool,
    request: &Move<'_>,
    allows: &impl Fn(&str) -> bool,
) -> Result<Outcome, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let Move {
        org,
        project,
        ingress,
        ..
    } = *request;
    // The service evaluates an unlocked snapshot and checks the receipt again before
    // attempting the write. A waiting human whose revision loses is stale, not a replay.
    let snapshot: Option<(String, Value)> = sqlx::query_as(card_query!("w.title, b.stages"))
        .bind(org)
        .bind(project)
        .bind(request.card)
        .bind(request.board)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((title, stages)) = snapshot else {
        return Ok(Outcome::OutsideContract);
    };
    let Some(from) = policy::admitted_from(&stages, allows) else {
        return Ok(Outcome::OutsideContract);
    };
    if let Some(result) = replay(&mut tx, org, project, ingress).await? {
        return Ok(Outcome::Replay(result));
    }
    // Board definition writers lock the board row before changing any phases.
    let locked: Option<bool> = sqlx::query_scalar(
        "SELECT true FROM factory_boards WHERE id = $1::uuid AND org_id = $2
         AND factory_project_id = $3 AND board_key = $4 AND revision = $5 FOR SHARE",
    )
    .bind(request.board_id)
    .bind(org)
    .bind(project)
    .bind(request.board)
    .bind(request.board_revision)
    .fetch_optional(&mut *tx)
    .await?;
    if locked.is_none() {
        return Ok(Outcome::OutsideContract);
    }
    let row = sqlx::query_as::<_, Row>(card_query!(
        "b.id::text AS id, b.stages, b.stage_history, b.revision,
             b.autonomy_armed_at IS NOT NULL AS armed",
        " FOR UPDATE OF b, w"
    ))
    .bind(org)
    .bind(project)
    .bind(request.card)
    .bind(request.board)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Ok(Outcome::OutsideContract);
    };
    let (transition, now): (String, DateTime<Utc>) = sqlx::query_as(
        "SELECT gen_random_uuid()::text, date_trunc('milliseconds', clock_timestamp())",
    )
    .fetch_one(&mut *tx)
    .await?;
    let clock = Clock { transition, now };
    let accepted = match policy::decide(row.into(), from, request, &clock) {
        Decision::OutsideContract => return Ok(Outcome::OutsideContract),
        Decision::Stale { result } => {
            return Ok(Outcome::Evaluated {
                result,
                from: from.to_owned(),
                title,
                changed: false,
                queued: false,
            });
        }
        Decision::Accepted(accepted) => accepted,
    };
    let policy::Accepted {
        result,
        card_id,
        next_revision,
        moved,
        changed,
        stage_history,
        decision,
    } = accepted;
    if changed {
        sqlx::query(
            "UPDATE factory_board_items SET autonomy_armed_at = NULL,
                 stages = CASE WHEN $2 THEN $3 ELSE stages END,
                 stage_history = CASE WHEN $2 THEN $4 ELSE stage_history END,
                 revision = $5, updated_at = CASE WHEN $2 THEN $6 ELSE updated_at END,
                 changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()),
                                       date_trunc('milliseconds', changed_at) + interval '1 millisecond')
             WHERE id = $1::uuid",
        )
        .bind(&card_id)
        .bind(moved)
        .bind(json!([request.stage]))
        .bind(sqlx::types::Json(stage_history))
        .bind(next_revision)
        .bind(clock.now)
        .execute(&mut *tx)
        .await?;
    }
    let evaluation: String = sqlx::query_scalar(
        "WITH receipt AS (INSERT INTO factory_rule_ingress
             (id, org_id, factory_project_id, identity, result, created_at)
             VALUES (gen_random_uuid(), $1, $2, $3, $4, $5) RETURNING id)
         INSERT INTO factory_rule_evaluations (id, ingress_id, created_at)
             SELECT gen_random_uuid(), id::text, $5 FROM receipt RETURNING id::text",
    )
    .bind(org)
    .bind(project)
    .bind(ingress)
    .bind(&result)
    .bind(clock.now)
    .fetch_one(&mut *tx)
    .await?;
    let queued = decision.is_some();
    if let Some(decision) = &decision {
        sqlx::query(
            "INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id,
                 work_item_id, idempotency_key, causal_chain, decision, status, attempts,
                 delivery_generation, failure_occurrence, available_at, created_at, updated_at)
             VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, '[]'::jsonb, $6, 'pending', 0, 0, 0, $7, $7, $7)",
        )
        .bind(org)
        .bind(project)
        .bind(evaluation)
        .bind(&card_id)
        .bind(decision["idempotencyKey"].as_str())
        .bind(decision)
        .bind(clock.now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Outcome::Evaluated {
        result,
        from: from.to_owned(),
        title,
        changed,
        queued,
    })
}
