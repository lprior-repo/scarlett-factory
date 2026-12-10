//! PostgreSQL leases for deferred decisions and pending starts: claim, renew, settle and retry writes
//! behind the Factory dispatcher. Ported from `storage/domains/work-items/base.js` (`#claimLeases`,
//! `#renewLease`, `#completeLease`, `#failLease`, `postponeDeferredDecision`, `proposeDeferredDecision`,
//! `nextClaimableAt`). Claims lock rows with `FOR UPDATE SKIP LOCKED`, so concurrent workers never
//! take the same row; every settle is fenced on `status = 'leased' AND lease_owner = $owner`.

use mastra_contracts::factory_dispatch_policy::DecisionLane;
use serde_json::Value;
use sqlx::{PgPool, Row, postgres::PgRow};

/// Row identity plus the claimant that must still hold the lease for a settle to apply.
#[derive(Clone, Copy, Debug)]
pub struct LeaseIdentity<'a> {
    pub id: &'a str,
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub owner_id: &'a str,
}

/// How many rows to claim, for whom, and until when the lease runs (epoch milliseconds).
#[derive(Clone, Copy, Debug)]
pub struct LeaseClaim<'a> {
    pub owner_id: &'a str,
    pub now_ms: i64,
    pub lease_expires_at_ms: i64,
    pub limit: i64,
}

/// A decision claim restricted to one dispatch lane; `None` claims from every lane.
#[derive(Clone, Copy, Debug)]
pub struct DecisionClaim<'a> {
    pub lease: LeaseClaim<'a>,
    pub lane: Option<DecisionLane>,
}

/// A failed attempt to write back. `advance_delivery_generation` is false when the execution already
/// completed, so a retry must not redeliver it.
#[derive(Clone, Copy, Debug)]
pub struct DecisionFailure<'a> {
    pub terminal: bool,
    pub advance_delivery_generation: bool,
    pub available_at_ms: i64,
    pub last_error: Option<&'a str>,
    pub failure_code: Option<&'a str>,
    pub now_ms: i64,
}

#[derive(Clone, Copy, Debug)]
pub struct PendingStartFailure {
    pub terminal: bool,
    pub available_at_ms: i64,
    pub now_ms: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeferredDecisionRow {
    pub id: String,
    pub org_id: String,
    pub factory_project_id: String,
    pub evaluation_id: String,
    pub work_item_id: Option<String>,
    pub source_key: Option<String>,
    pub idempotency_key: String,
    pub causal_chain: Value,
    pub actor: Option<Value>,
    pub decision: Value,
    pub status: String,
    pub attempts: i32,
    pub delivery_generation: i32,
    pub failure_occurrence: i32,
    pub available_at_ms: i64,
    pub lease_owner: Option<String>,
    pub lease_expires_at_ms: Option<i64>,
    pub last_error: Option<String>,
    pub failure_code: Option<String>,
    pub approved_at_ms: Option<i64>,
    pub approved_by: Option<String>,
    pub completed_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PendingStartRow {
    pub id: String,
    pub org_id: String,
    pub factory_project_id: String,
    pub binding_id: String,
    pub kickoff_key: String,
    pub message: Option<String>,
    pub status: String,
    pub attempts: i32,
    pub available_at_ms: i64,
    pub lease_owner: Option<String>,
    pub lease_expires_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Run-bearing decisions: the types that start or wait on an agent run (`isRunBearingDecision`).
const RUN_BEARING: &str =
    "COALESCE(decision->>'type' IN ('invokeSkill', 'sendMessage', 'signalActivity'), FALSE)";

/// `isInteractiveDecision`, a person's reply on a root event (`COALESCE` keeps missing fields false).
const INTERACTIVE: &str = "COALESCE(decision->>'type' IN ('sendMessage', 'signalActivity') \
    AND decision->>'idleBehavior' IS DISTINCT FROM 'persist' \
    AND causal_chain = '[]'::jsonb \
    AND actor->>'type' = 'github' \
    AND actor->'human' = 'true'::jsonb \
    AND actor->'trusted' = 'true'::jsonb \
    AND actor->'factoryAuthored' = 'false'::jsonb, FALSE)";

fn lane_predicate(lane: Option<DecisionLane>) -> String {
    match lane {
        None => "TRUE".to_owned(),
        Some(DecisionLane::Interactive) => INTERACTIVE.to_owned(),
        Some(DecisionLane::Automated) => format!("{RUN_BEARING} AND NOT {INTERACTIVE}"),
        Some(DecisionLane::Bookkeeping) => format!("NOT {RUN_BEARING}"),
    }
}

const DECISION_COLUMNS: &str = "id::text AS id, org_id, factory_project_id, evaluation_id, \
    work_item_id, source_key, idempotency_key, causal_chain, actor, decision, status, attempts, \
    delivery_generation, failure_occurrence, \
    (extract(epoch from available_at) * 1000)::float8 AS available_at_ms, lease_owner, \
    (extract(epoch from lease_expires_at) * 1000)::float8 AS lease_expires_at_ms, last_error, \
    failure_code, (extract(epoch from approved_at) * 1000)::float8 AS approved_at_ms, approved_by, \
    (extract(epoch from completed_at) * 1000)::float8 AS completed_at_ms, \
    (extract(epoch from created_at) * 1000)::float8 AS created_at_ms, \
    (extract(epoch from updated_at) * 1000)::float8 AS updated_at_ms";

pub(crate) const PENDING_START_COLUMNS: &str = "id::text AS id, org_id, factory_project_id, binding_id, \
    kickoff_key, message, status, attempts, \
    (extract(epoch from available_at) * 1000)::float8 AS available_at_ms, lease_owner, \
    (extract(epoch from lease_expires_at) * 1000)::float8 AS lease_expires_at_ms, \
    (extract(epoch from created_at) * 1000)::float8 AS created_at_ms, \
    (extract(epoch from updated_at) * 1000)::float8 AS updated_at_ms";

/// Rows a claim may take: due `pending`/`retry`, or `leased` past its expiry.
const CLAIMABLE: &str = "((status IN ('pending', 'retry') AND available_at <= to_timestamp($1::float8 / 1000::float8)) \
    OR (status = 'leased' AND lease_expires_at <= to_timestamp($1::float8 / 1000::float8)))";

fn decision_claim_sql(lane: &str) -> String {
    format!(
        "WITH picked AS (
            SELECT id FROM factory_deferred_decisions
            WHERE {CLAIMABLE} AND {lane}
            ORDER BY created_at ASC
            LIMIT $2
            FOR UPDATE SKIP LOCKED
        ), updated AS (
            UPDATE factory_deferred_decisions AS d
            SET status = 'leased', attempts = d.attempts + 1, lease_owner = $3,
                lease_expires_at = to_timestamp($4::float8 / 1000::float8),
                last_error = NULL, failure_code = NULL,
                updated_at = to_timestamp($1::float8 / 1000::float8)
            FROM picked
            WHERE d.id = picked.id
            RETURNING d.*
        )
        SELECT {DECISION_COLUMNS} FROM updated ORDER BY created_at ASC"
    )
}

fn pending_start_claim_sql() -> String {
    format!(
        "WITH picked AS (
            SELECT id FROM factory_pending_starts
            WHERE {CLAIMABLE}
            ORDER BY created_at ASC
            LIMIT $2
            FOR UPDATE SKIP LOCKED
        ), updated AS (
            UPDATE factory_pending_starts AS p
            SET status = 'leased', attempts = p.attempts + 1, lease_owner = $3,
                lease_expires_at = to_timestamp($4::float8 / 1000::float8),
                updated_at = to_timestamp($1::float8 / 1000::float8)
            FROM picked
            WHERE p.id = picked.id
            RETURNING p.*
        )
        SELECT {PENDING_START_COLUMNS} FROM updated ORDER BY created_at ASC"
    )
}

/// Claim up to `claim.limit` deferred decisions in one lane, oldest first.
pub async fn claim_deferred_decisions(
    pool: &PgPool,
    claim: DecisionClaim<'_>,
) -> Result<Vec<DeferredDecisionRow>, sqlx::Error> {
    let sql = decision_claim_sql(&lane_predicate(claim.lane));
    let rows = sqlx::query(&sql)
        .bind(claim.lease.now_ms as f64)
        .bind(claim.lease.limit)
        .bind(claim.lease.owner_id)
        .bind(claim.lease.lease_expires_at_ms as f64)
        .fetch_all(pool)
        .await?;
    rows.iter().map(decision_from_row).collect()
}

/// Claim up to `claim.limit` pending kickoffs, oldest first.
pub async fn claim_pending_starts(
    pool: &PgPool,
    claim: LeaseClaim<'_>,
) -> Result<Vec<PendingStartRow>, sqlx::Error> {
    let rows = sqlx::query(&pending_start_claim_sql())
        .bind(claim.now_ms as f64)
        .bind(claim.limit)
        .bind(claim.owner_id)
        .bind(claim.lease_expires_at_ms as f64)
        .fetch_all(pool)
        .await?;
    rows.iter().map(pending_start_from_row).collect()
}

const RENEW_DECISION: &str = "UPDATE factory_deferred_decisions
    SET lease_expires_at = to_timestamp($5::float8 / 1000::float8),
        updated_at = to_timestamp($6::float8 / 1000::float8)
    WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
      AND status = 'leased' AND lease_owner = $4";

const RENEW_PENDING_START: &str = "UPDATE factory_pending_starts
    SET lease_expires_at = to_timestamp($5::float8 / 1000::float8),
        updated_at = to_timestamp($6::float8 / 1000::float8)
    WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
      AND status = 'leased' AND lease_owner = $4";

/// Extend a held lease. `false` means the caller no longer holds it.
pub async fn renew_deferred_decision(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    lease_expires_at_ms: i64,
    now_ms: i64,
) -> Result<bool, sqlx::Error> {
    renew(pool, RENEW_DECISION, identity, lease_expires_at_ms, now_ms).await
}

pub async fn renew_pending_start(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    lease_expires_at_ms: i64,
    now_ms: i64,
) -> Result<bool, sqlx::Error> {
    renew(
        pool,
        RENEW_PENDING_START,
        identity,
        lease_expires_at_ms,
        now_ms,
    )
    .await
}

async fn renew(
    pool: &PgPool,
    sql: &str,
    identity: LeaseIdentity<'_>,
    lease_expires_at_ms: i64,
    now_ms: i64,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(sql)
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(lease_expires_at_ms as f64)
        .bind(now_ms as f64)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() == 1)
}

/// Settle a leased decision as `succeeded` (completed) or `superseded` (card moved on; nothing ran).
async fn settle_decision(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    status: &str,
    now_ms: i64,
) -> Result<Option<DeferredDecisionRow>, sqlx::Error> {
    let sql = format!(
        "UPDATE factory_deferred_decisions
        SET status = $5, lease_owner = NULL, lease_expires_at = NULL,
            completed_at = to_timestamp($6::float8 / 1000::float8),
            updated_at = to_timestamp($6::float8 / 1000::float8)
        WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
          AND status = 'leased' AND lease_owner = $4
        RETURNING {DECISION_COLUMNS}"
    );
    sqlx::query(&sql)
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(status)
        .bind(now_ms as f64)
        .fetch_optional(pool)
        .await?
        .as_ref()
        .map(decision_from_row)
        .transpose()
}

pub async fn complete_deferred_decision(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    now_ms: i64,
) -> Result<Option<DeferredDecisionRow>, sqlx::Error> {
    settle_decision(pool, identity, "succeeded", now_ms).await
}

pub async fn supersede_leased_decision(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    now_ms: i64,
) -> Result<Option<DeferredDecisionRow>, sqlx::Error> {
    settle_decision(pool, identity, "superseded", now_ms).await
}

/// Hand a leased decision back untouched until `available_at_ms`: it did nothing, so the claim is
/// not an attempt (attempts drop back by one) and leaves no error.
pub async fn postpone_deferred_decision(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    available_at_ms: i64,
    now_ms: i64,
) -> Result<Option<DeferredDecisionRow>, sqlx::Error> {
    let sql = format!(
        "UPDATE factory_deferred_decisions
        SET status = 'pending', attempts = GREATEST(0, attempts - 1),
            available_at = to_timestamp($5::float8 / 1000::float8),
            lease_owner = NULL, lease_expires_at = NULL,
            updated_at = to_timestamp($6::float8 / 1000::float8)
        WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
          AND status = 'leased' AND lease_owner = $4
        RETURNING {DECISION_COLUMNS}"
    );
    sqlx::query(&sql)
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(available_at_ms as f64)
        .bind(now_ms as f64)
        .fetch_optional(pool)
        .await?
        .as_ref()
        .map(decision_from_row)
        .transpose()
}

/// Park a claimed effect for a person's approval. `proposed` rows are never claimed by the dispatcher.
pub async fn propose_deferred_decision(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    now_ms: i64,
) -> Result<Option<DeferredDecisionRow>, sqlx::Error> {
    let sql = format!(
        "UPDATE factory_deferred_decisions
        SET status = 'proposed', attempts = 0, lease_owner = NULL, lease_expires_at = NULL,
            updated_at = to_timestamp($5::float8 / 1000::float8)
        WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
          AND status = 'leased' AND lease_owner = $4
        RETURNING {DECISION_COLUMNS}"
    );
    sqlx::query(&sql)
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(now_ms as f64)
        .fetch_optional(pool)
        .await?
        .as_ref()
        .map(decision_from_row)
        .transpose()
}

/// A failed dispatch. Terminal failures end in `failed` and count a failure occurrence; retryable
/// ones return to `retry` at `available_at`, advancing the delivery generation unless the execution
/// already completed.
pub async fn fail_deferred_decision(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    failure: DecisionFailure<'_>,
) -> Result<Option<DeferredDecisionRow>, sqlx::Error> {
    let sql = format!(
        "UPDATE factory_deferred_decisions
        SET status = CASE WHEN $5::bool THEN 'failed' ELSE 'retry' END,
            delivery_generation = delivery_generation
                + CASE WHEN NOT $5::bool AND $6::bool THEN 1 ELSE 0 END,
            available_at = to_timestamp($7::float8 / 1000::float8),
            lease_owner = NULL, lease_expires_at = NULL,
            last_error = $8, failure_code = $9,
            completed_at = CASE WHEN $5::bool THEN to_timestamp($10::float8 / 1000::float8) END,
            failure_occurrence = failure_occurrence + CASE WHEN $5::bool THEN 1 ELSE 0 END,
            updated_at = to_timestamp($10::float8 / 1000::float8)
        WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
          AND status = 'leased' AND lease_owner = $4
        RETURNING {DECISION_COLUMNS}"
    );
    sqlx::query(&sql)
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(failure.terminal)
        .bind(failure.advance_delivery_generation)
        .bind(failure.available_at_ms as f64)
        .bind(failure.last_error)
        .bind(failure.failure_code)
        .bind(failure.now_ms as f64)
        .fetch_optional(pool)
        .await?
        .as_ref()
        .map(decision_from_row)
        .transpose()
}

pub async fn complete_pending_start(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    now_ms: i64,
) -> Result<Option<PendingStartRow>, sqlx::Error> {
    let sql = format!(
        "UPDATE factory_pending_starts
        SET status = 'sent', lease_owner = NULL, lease_expires_at = NULL,
            updated_at = to_timestamp($5::float8 / 1000::float8)
        WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
          AND status = 'leased' AND lease_owner = $4
        RETURNING {PENDING_START_COLUMNS}"
    );
    sqlx::query(&sql)
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(now_ms as f64)
        .fetch_optional(pool)
        .await?
        .as_ref()
        .map(pending_start_from_row)
        .transpose()
}

pub async fn fail_pending_start(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    failure: PendingStartFailure,
) -> Result<Option<PendingStartRow>, sqlx::Error> {
    let sql = format!(
        "UPDATE factory_pending_starts
        SET status = CASE WHEN $5::bool THEN 'failed' ELSE 'retry' END,
            available_at = to_timestamp($6::float8 / 1000::float8),
            lease_owner = NULL, lease_expires_at = NULL,
            updated_at = to_timestamp($7::float8 / 1000::float8)
        WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
          AND status = 'leased' AND lease_owner = $4
        RETURNING {PENDING_START_COLUMNS}"
    );
    sqlx::query(&sql)
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(failure.terminal)
        .bind(failure.available_at_ms as f64)
        .bind(failure.now_ms as f64)
        .fetch_optional(pool)
        .await?
        .as_ref()
        .map(pending_start_from_row)
        .transpose()
}

/// Earliest moment either lease table has claimable work: a due `pending`/`retry` row's
/// `available_at`, or a `leased` row's expiry. `None` when nothing is queued.
pub async fn next_claimable_at_ms(pool: &PgPool) -> Result<Option<i64>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT (extract(epoch from min(due_at)) * 1000)::float8 AS next_ms FROM (
            SELECT available_at AS due_at FROM factory_deferred_decisions
                WHERE status IN ('pending', 'retry')
            UNION ALL
            SELECT lease_expires_at FROM factory_deferred_decisions WHERE status = 'leased'
            UNION ALL
            SELECT available_at FROM factory_pending_starts WHERE status IN ('pending', 'retry')
            UNION ALL
            SELECT lease_expires_at FROM factory_pending_starts WHERE status = 'leased'
        ) AS due",
    )
    .fetch_one(pool)
    .await?;
    Ok(row
        .try_get::<Option<f64>, _>("next_ms")?
        .map(|ms| ms.round() as i64))
}

fn required_ms(row: &PgRow, column: &str) -> Result<i64, sqlx::Error> {
    Ok(row.try_get::<f64, _>(column)?.round() as i64)
}

fn optional_ms(row: &PgRow, column: &str) -> Result<Option<i64>, sqlx::Error> {
    Ok(row
        .try_get::<Option<f64>, _>(column)?
        .map(|ms| ms.round() as i64))
}

fn decision_from_row(row: &PgRow) -> Result<DeferredDecisionRow, sqlx::Error> {
    Ok(DeferredDecisionRow {
        id: row.try_get("id")?,
        org_id: row.try_get("org_id")?,
        factory_project_id: row.try_get("factory_project_id")?,
        evaluation_id: row.try_get("evaluation_id")?,
        work_item_id: row.try_get("work_item_id")?,
        source_key: row.try_get("source_key")?,
        idempotency_key: row.try_get("idempotency_key")?,
        causal_chain: row.try_get("causal_chain")?,
        actor: row.try_get("actor")?,
        decision: row.try_get("decision")?,
        status: row.try_get("status")?,
        attempts: row.try_get("attempts")?,
        delivery_generation: row.try_get("delivery_generation")?,
        failure_occurrence: row.try_get("failure_occurrence")?,
        available_at_ms: required_ms(row, "available_at_ms")?,
        lease_owner: row.try_get("lease_owner")?,
        lease_expires_at_ms: optional_ms(row, "lease_expires_at_ms")?,
        last_error: row.try_get("last_error")?,
        failure_code: row.try_get("failure_code")?,
        approved_at_ms: optional_ms(row, "approved_at_ms")?,
        approved_by: row.try_get("approved_by")?,
        completed_at_ms: optional_ms(row, "completed_at_ms")?,
        created_at_ms: required_ms(row, "created_at_ms")?,
        updated_at_ms: required_ms(row, "updated_at_ms")?,
    })
}

pub(crate) fn pending_start_from_row(row: &PgRow) -> Result<PendingStartRow, sqlx::Error> {
    Ok(PendingStartRow {
        id: row.try_get("id")?,
        org_id: row.try_get("org_id")?,
        factory_project_id: row.try_get("factory_project_id")?,
        binding_id: row.try_get("binding_id")?,
        kickoff_key: row.try_get("kickoff_key")?,
        message: row.try_get("message")?,
        status: row.try_get("status")?,
        attempts: row.try_get("attempts")?,
        available_at_ms: required_ms(row, "available_at_ms")?,
        lease_owner: row.try_get("lease_owner")?,
        lease_expires_at_ms: optional_ms(row, "lease_expires_at_ms")?,
        created_at_ms: required_ms(row, "created_at_ms")?,
        updated_at_ms: required_ms(row, "updated_at_ms")?,
    })
}
