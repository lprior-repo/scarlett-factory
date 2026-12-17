use mastra_contracts::factory_dispatch_policy::DecisionLane;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction, postgres::PgRow};

#[derive(Clone, Copy, Debug)]
pub struct LeaseIdentity<'a> {
    pub id: &'a str,
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub owner_id: &'a str,
}

#[derive(Clone, Copy, Debug)]
pub struct LeaseClaim<'a> {
    pub owner_id: &'a str,
    pub now_ms: i64,
    pub lease_expires_at_ms: i64,
    pub limit: i64,
}

#[derive(Clone, Copy, Debug)]
pub struct DecisionClaim<'a> {
    pub lease: LeaseClaim<'a>,
    pub lane: Option<DecisionLane>,
}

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

const RUN_BEARING: &str =
    "COALESCE(decision->>'type' IN ('invokeSkill', 'sendMessage', 'signalActivity'), FALSE)";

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

const CLAIMABLE: &str = "((status IN ('pending', 'retry') AND available_at <= to_timestamp($1::float8 / 1000::float8)) \
    OR (status = 'leased' AND lease_expires_at <= to_timestamp($1::float8 / 1000::float8)))";

fn decision_claim_sql(filter: &str, fenced: bool) -> String {
    format!(
        "WITH picked AS (
            SELECT id FROM factory_deferred_decisions
            WHERE {CLAIMABLE} AND {filter}
            ORDER BY created_at ASC
            LIMIT $2
            FOR UPDATE SKIP LOCKED
        ), updated AS (
            UPDATE factory_deferred_decisions AS d
            SET status = 'leased', attempts = d.attempts + 1, lease_owner = {owner},
                lease_expires_at = to_timestamp($4::float8 / 1000::float8),
                last_error = NULL, failure_code = NULL,
                updated_at = to_timestamp($1::float8 / 1000::float8)
            FROM picked
            WHERE d.id = picked.id
            RETURNING d.*
        )
        SELECT {DECISION_COLUMNS} FROM updated ORDER BY created_at ASC",
        owner = if fenced {
            "$3::text || ':' || gen_random_uuid()::text"
        } else {
            "$3"
        },
    )
}

async fn claim_decisions(
    pool: &PgPool,
    lease: LeaseClaim<'_>,
    filter: &str,
    org_id: Option<&str>,
    fenced: bool,
) -> Result<Vec<DeferredDecisionRow>, sqlx::Error> {
    let sql = decision_claim_sql(filter, fenced);
    let query = sqlx::query(&sql)
        .bind(lease.now_ms as f64)
        .bind(lease.limit)
        .bind(lease.owner_id)
        .bind(lease.lease_expires_at_ms as f64);
    let rows = if let Some(org_id) = org_id {
        query.bind(org_id).fetch_all(pool).await?
    } else {
        query.fetch_all(pool).await?
    };
    rows.iter().map(decision_from_row).collect()
}

fn pending_start_claim_sql(org_scoped: bool) -> String {
    format!(
        "WITH picked AS (
            SELECT id FROM factory_pending_starts
            WHERE {CLAIMABLE} {org_filter}
            ORDER BY created_at ASC
            LIMIT $2
            FOR UPDATE SKIP LOCKED
        ), updated AS (
            UPDATE factory_pending_starts AS p
            SET status = 'leased', attempts = {attempts}, lease_owner = {lease_owner},
                lease_expires_at = to_timestamp($4::float8 / 1000::float8),
                updated_at = to_timestamp($1::float8 / 1000::float8)
            FROM picked
            WHERE p.id = picked.id
            RETURNING p.*
        )
        SELECT {PENDING_START_COLUMNS} FROM updated ORDER BY created_at ASC",
        lease_owner = if org_scoped { "$3::text || ':' || gen_random_uuid()::text" } else { "$3" },
        attempts = if org_scoped { "CASE WHEN p.status = 'leased' THEN p.attempts ELSE p.attempts + 1 END" } else { "p.attempts + 1" },
        org_filter = if org_scoped {
            "AND org_id = $5 AND message IS NOT NULL"
        } else {
            ""
        }
    )
}

pub async fn claim_deferred_decisions(
    pool: &PgPool,
    claim: DecisionClaim<'_>,
) -> Result<Vec<DeferredDecisionRow>, sqlx::Error> {
    claim_decisions(pool, claim.lease, &lane_predicate(claim.lane), None, false).await
}

pub async fn claim_supported_decisions(
    pool: &PgPool,
    claim: DecisionClaim<'_>,
    org_id: &str,
) -> Result<Vec<DeferredDecisionRow>, sqlx::Error> {
    let filter = format!(
        "{} AND org_id = $5 AND ((decision->>'type' = 'invokeSkill' AND work_item_id IS NOT NULL) \
         OR (decision->>'type' = 'sendMessage' AND work_item_id IS NOT NULL \
         AND idempotency_key NOT LIKE 'factory-stage:%' \
         AND idempotency_key NOT LIKE 'intake-route-again:%' \
         AND decision->>'idleBehavior' IS DISTINCT FROM 'persist' \
         AND COALESCE(decision->>'prepareBinding', 'false') <> 'true'))",
        lane_predicate(claim.lane)
    );
    claim_decisions(pool, claim.lease, &filter, Some(org_id), true).await
}

pub async fn claim_gitlab_authoring(
    pool: &PgPool,
    lease: LeaseClaim<'_>,
    org_id: &str,
) -> Result<Vec<DeferredDecisionRow>, sqlx::Error> {
    let filter = "org_id = $5 AND work_item_id IS NOT NULL \
        AND decision->>'type' = 'sendMessage' \
        AND actor->>'type' = 'gitlab' AND actor->'trusted' = 'true'::jsonb \
        AND actor->'factoryAuthored' = 'false'::jsonb \
        AND ((idempotency_key LIKE 'gitlab:%:address-merge-request-comment' \
              AND decision->>'priority' = 'high') \
          OR (idempotency_key LIKE 'gitlab:%:assess-work-completion' \
              AND decision->>'priority' IS NULL)) \
        AND decision->>'idempotencyKey' = idempotency_key \
        AND NOT (decision ? 'untrustedPullRequestEvent') \
        AND NOT (decision ? 'prepareBinding')";
    claim_decisions(pool, lease, filter, Some(org_id), false).await
}

pub async fn claim_pending_starts(
    pool: &PgPool,
    claim: LeaseClaim<'_>,
) -> Result<Vec<PendingStartRow>, sqlx::Error> {
    let rows = sqlx::query(&pending_start_claim_sql(false))
        .bind(claim.now_ms as f64)
        .bind(claim.limit)
        .bind(claim.owner_id)
        .bind(claim.lease_expires_at_ms as f64)
        .fetch_all(pool)
        .await?;
    rows.iter().map(pending_start_from_row).collect()
}

pub async fn claim_pending_starts_for_org(
    pool: &PgPool,
    claim: LeaseClaim<'_>,
    org_id: &str,
) -> Result<Vec<PendingStartRow>, sqlx::Error> {
    let rows = sqlx::query(&pending_start_claim_sql(true))
        .bind(claim.now_ms as f64)
        .bind(claim.limit)
        .bind(claim.owner_id)
        .bind(claim.lease_expires_at_ms as f64)
        .bind(org_id)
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

pub async fn defer_pending_start(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    available_at_ms: i64,
    now_ms: i64,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE factory_pending_starts
         SET status = 'pending', attempts = GREATEST(0, attempts - 1),
             available_at = to_timestamp($5::float8 / 1000.0),
             lease_owner = NULL, lease_expires_at = NULL,
             updated_at = to_timestamp($6::float8 / 1000.0)
         WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
           AND status = 'leased' AND lease_owner = $4",
    )
    .bind(identity.id)
    .bind(identity.org_id)
    .bind(identity.factory_project_id)
    .bind(identity.owner_id)
    .bind(available_at_ms as f64)
    .bind(now_ms as f64)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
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

pub async fn propose_deferred_decision(
    executor: impl sqlx::PgExecutor<'_>,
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
        .fetch_optional(executor)
        .await?
        .as_ref()
        .map(decision_from_row)
        .transpose()
}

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

#[derive(Clone, Copy)]
pub enum PendingClaimUpdate {
    Renew { until_ms: i64 },
    Defer { until_ms: i64 },
    Complete,
    Fail { terminal: bool, retry_at_ms: i64, run_attempt: i64 },
}

pub async fn begin_claim_transaction(pool: &PgPool) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('lock_timeout', '1s', true),
                        set_config('statement_timeout', '3s', true),
                        set_config('idle_in_transaction_session_timeout', '5s', true)")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

pub async fn update_pending_claim(
    tx: &mut Transaction<'_, Postgres>,
    lease: LeaseIdentity<'_>,
    binding_id: &str,
    attempt: i64,
    update: PendingClaimUpdate,
) -> Result<bool, sqlx::Error> {
    let (status, next_attempt, until_ms) = match update {
        PendingClaimUpdate::Renew { until_ms } => ("leased", attempt, Some(until_ms)),
        PendingClaimUpdate::Defer { until_ms } => ("pending", attempt.saturating_sub(1).max(0), Some(until_ms)),
        PendingClaimUpdate::Complete => ("sent", attempt, None),
        PendingClaimUpdate::Fail { terminal, retry_at_ms, run_attempt } => {
            (if terminal { "failed" } else { "retry" }, run_attempt, Some(retry_at_ms))
        }
    };
    let result = sqlx::query(
        "UPDATE factory_pending_starts
         SET status = $7::text, attempts = $8::bigint::integer, updated_at = clock_timestamp(),
             lease_owner = CASE WHEN $7 = 'leased' THEN lease_owner END,
             lease_expires_at = CASE WHEN $7 = 'leased' THEN to_timestamp($9::float8 / 1000.0) END,
             available_at = CASE WHEN $7 IN ('pending', 'retry', 'failed')
                             THEN to_timestamp($9::float8 / 1000.0) ELSE available_at END
         WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
           AND lease_owner = $4 AND binding_id = $5 AND attempts::bigint = $6
           AND status = 'leased' AND lease_expires_at > clock_timestamp()",
    )
    .bind(lease.id)
    .bind(lease.org_id)
    .bind(lease.factory_project_id)
    .bind(lease.owner_id)
    .bind(binding_id)
    .bind(attempt)
    .bind(status)
    .bind(next_attempt)
    .bind(until_ms.map(|ms| ms as f64))
    .execute(&mut **tx)
    .await?;
    Ok(result.rows_affected() == 1)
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
