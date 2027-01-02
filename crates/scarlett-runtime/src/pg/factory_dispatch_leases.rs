use std::borrow::Cow;

use scarlett_core::contracts::factory_dispatch_policy::DecisionLane;
use scarlett_core::guards;
use serde_json::Value;
use sqlx::{PgExecutor, PgPool, Postgres, Row, Transaction, postgres::PgRow};
use uuid::Uuid;

use super::work_item_funding::end_attempts_in;

const MAX_CLAIM_GENERATION: u64 = 9_223_372_036_854_775_807;
const MAX_DELIVERY_GENERATION: u64 = 2_147_483_647;

#[derive(Clone, Copy, Debug)]
pub struct LeaseIdentity<'a> {
    pub id: &'a str,
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub owner_id: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaimGeneration(u64);

impl ClaimGeneration {
    pub fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeliveryGeneration(u64);

impl DeliveryGeneration {
    pub fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy)]
struct ParsedLeaseToken {
    delivery_generation: Option<u64>,
    claim_generation: u64,
}

fn generated_counter(value: &str, maximum: u64, allow_zero: bool) -> Option<u64> {
    if value.is_empty()
        || !value.bytes().all(|byte| byte.is_ascii_digit())
        || (value.len() > 1 && value.starts_with('0'))
    {
        return None;
    }
    let counter = match value.parse::<u64>() {
        Ok(counter) => counter,
        Err(_) => return None,
    };
    (counter <= maximum && (allow_zero || counter != 0)).then_some(counter)
}

fn parse_lease_token(lease_owner: &str, deferred: bool) -> Option<ParsedLeaseToken> {
    let (prefix, nonce) = lease_owner.rsplit_once(':')?;
    if nonce.len() != 36
        || !nonce.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        })
        || Uuid::parse_str(nonce).is_err()
    {
        return None;
    }
    let (prefix, claim) = prefix.rsplit_once(':')?;
    let claim_generation = generated_counter(claim, MAX_CLAIM_GENERATION, false)?;
    let (prefix, delivery_generation) = if deferred {
        let (prefix, delivery) = prefix.rsplit_once(':')?;
        (
            prefix,
            Some(generated_counter(delivery, MAX_DELIVERY_GENERATION, true)?),
        )
    } else {
        (prefix, None)
    };
    let (owner, attempt) = prefix.rsplit_once(':')?;
    if owner.is_empty() || generated_counter(attempt, MAX_DELIVERY_GENERATION, false).is_none() {
        return None;
    }
    Some(ParsedLeaseToken {
        delivery_generation,
        claim_generation,
    })
}

pub fn delivery_generation(lease_owner: &str) -> Option<DeliveryGeneration> {
    parse_lease_token(lease_owner, true)?
        .delivery_generation
        .map(DeliveryGeneration)
}

pub fn claim_generation(lease_owner: &str) -> Option<ClaimGeneration> {
    parse_lease_token(lease_owner, true)
        .or_else(|| parse_lease_token(lease_owner, false))
        .map(|token| ClaimGeneration(token.claim_generation))
}

pub(crate) fn pending_lease_claim_generation(lease_owner: &str) -> Option<i64> {
    let token = parse_lease_token(lease_owner, false)?;
    match i64::try_from(token.claim_generation) {
        Ok(generation) => Some(generation),
        Err(_) => None,
    }
}

fn deferred_lease_generations(lease_owner: &str) -> Option<(i64, i64)> {
    let token = parse_lease_token(lease_owner, true)?;
    let claim_generation = match i64::try_from(token.claim_generation) {
        Ok(generation) => generation,
        Err(_) => return None,
    };
    let delivery_generation = match i64::try_from(token.delivery_generation?) {
        Ok(generation) => generation,
        Err(_) => return None,
    };
    Some((claim_generation, delivery_generation))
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
pub struct PendingStartFailure<'a> {
    pub terminal: bool,
    pub available_at_ms: i64,
    pub failure_code: &'a str,
    pub last_error: &'a str,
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
    pub claim_generation: u64,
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
    pub claim_generation: u64,
    pub available_at_ms: i64,
    pub lease_owner: Option<String>,
    pub lease_expires_at_ms: Option<i64>,
    pub failure_code: Option<String>,
    pub last_error: Option<String>,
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

pub(super) fn lane_predicate(lane: Option<DecisionLane>) -> Cow<'static, str> {
    match lane {
        None => Cow::Borrowed("TRUE"),
        Some(DecisionLane::Interactive) => Cow::Borrowed(INTERACTIVE),
        Some(DecisionLane::Automated) => Cow::Owned(format!("{RUN_BEARING} AND NOT {INTERACTIVE}")),
        Some(DecisionLane::Bookkeeping) => Cow::Owned(format!("NOT {RUN_BEARING}")),
    }
}

const DECISION_COLUMNS: &str = "id::text AS id, org_id, factory_project_id, evaluation_id, \
    work_item_id, source_key, idempotency_key, causal_chain, actor, decision, status, attempts, \
    claim_generation, delivery_generation, failure_occurrence, \
    (extract(epoch from available_at) * 1000)::float8 AS available_at_ms, lease_owner, \
    (extract(epoch from lease_expires_at) * 1000)::float8 AS lease_expires_at_ms, last_error, \
    failure_code, (extract(epoch from approved_at) * 1000)::float8 AS approved_at_ms, approved_by, \
    (extract(epoch from completed_at) * 1000)::float8 AS completed_at_ms, \
    (extract(epoch from created_at) * 1000)::float8 AS created_at_ms, \
    (extract(epoch from updated_at) * 1000)::float8 AS updated_at_ms";

pub(crate) const PENDING_START_COLUMNS: &str = "id::text AS id, org_id, factory_project_id, binding_id, \
    kickoff_key, message, status, attempts, claim_generation, \
    (extract(epoch from available_at) * 1000)::float8 AS available_at_ms, lease_owner, \
     (extract(epoch from lease_expires_at) * 1000)::float8 AS lease_expires_at_ms, \
     failure_code, last_error, \
     (extract(epoch from created_at) * 1000)::float8 AS created_at_ms, \
    (extract(epoch from updated_at) * 1000)::float8 AS updated_at_ms";

const CLAIMABLE: &str = "((status IN ('pending', 'retry') AND available_at <= to_timestamp($1::float8 / 1000::float8)) \
    OR (status = 'leased' AND lease_expires_at <= clock_timestamp()))";

fn decision_claim_sql(filter: &str) -> String {
    format!(
        "WITH picked AS (
            SELECT id FROM factory_deferred_decisions
            WHERE {CLAIMABLE} AND {filter}
              AND CASE WHEN work_item_id IS NULL OR decision->>'type' IS DISTINCT FROM 'invokeSkill'
                OR {EXECUTED_DECISION} THEN true
                ELSE NOT factory_planning_blocks_claim(org_id, factory_project_id, work_item_id) END
              AND (decision->>'priorityClass' IS DISTINCT FROM 'speculative' OR (
                decision->>'budgetUnits' ~ '^[1-9][0-9]{{0,8}}$' AND NOT EXISTS (
                    SELECT 1 FROM factory_deferred_decisions busy
                     WHERE busy.org_id=factory_deferred_decisions.org_id
                       AND busy.factory_project_id=factory_deferred_decisions.factory_project_id
                       AND busy.id<>factory_deferred_decisions.id AND (
                         (busy.status='leased' AND busy.lease_expires_at>clock_timestamp()) OR
                         (busy.status IN ('pending','retry') AND busy.available_at<=to_timestamp($1::float8/1000)
                          AND (busy.decision->>'priorityClass' IS DISTINCT FROM 'speculative' OR
                              (busy.created_at,busy.id)<(factory_deferred_decisions.created_at,factory_deferred_decisions.id)))
                       ))))
              AND (NULLIF(decision->>'fenceKey','') IS NULL OR NOT EXISTS (
                SELECT 1 FROM factory_deferred_decisions held WHERE held.org_id=factory_deferred_decisions.org_id
                  AND held.factory_project_id=factory_deferred_decisions.factory_project_id AND held.id<>factory_deferred_decisions.id
                  AND held.decision->>'fenceKey'=factory_deferred_decisions.decision->>'fenceKey'
                  AND ((held.status='leased' AND held.lease_expires_at>clock_timestamp()) OR
                       (held.status IN ('pending','retry') AND held.available_at<=to_timestamp($1::float8/1000)
                        AND (held.created_at,held.id)<(factory_deferred_decisions.created_at,factory_deferred_decisions.id)
                        AND held.decision->>'priorityClass' IS DISTINCT FROM 'speculative'))))
            ORDER BY CASE WHEN decision->>'priorityClass'='speculative' THEN 2
                  WHEN decision->>'priorityClass'='verify_merge' OR decision->>'role' IN ('verify','merge','review') THEN 0
                  ELSE 1 END,created_at,id
            LIMIT $2
            FOR UPDATE SKIP LOCKED
        ), updated AS (
            UPDATE factory_deferred_decisions AS d
            SET status = 'leased', attempts = d.attempts + 1, claim_generation = d.claim_generation + 1,
                lease_owner = {owner},
                lease_expires_at = clock_timestamp() + greatest(
                    to_timestamp($4::float8 / 1000::float8) - to_timestamp($1::float8 / 1000::float8),
                    interval '0 seconds'
                ),
                last_error = NULL, failure_code = NULL,
                updated_at = to_timestamp($1::float8 / 1000::float8)
            FROM picked
            WHERE d.id = picked.id
            RETURNING d.*
        )
        SELECT {DECISION_COLUMNS} FROM updated ORDER BY CASE WHEN decision->>'priorityClass'='speculative' THEN 2
                  WHEN decision->>'priorityClass'='verify_merge' OR decision->>'role' IN ('verify','merge','review') THEN 0
                  ELSE 1 END,created_at,id",
        owner = "$3::text || ':' || (d.attempts + 1)::text || ':' || d.delivery_generation::text || ':' || (d.claim_generation + 1)::text || ':' || gen_random_uuid()::text",
    )
}

pub(super) async fn claim_decisions<'e, E: PgExecutor<'e>>(
    executor: E,
    lease: LeaseClaim<'_>,
    filter: &str,
    org_id: Option<&str>,
) -> Result<Vec<DeferredDecisionRow>, sqlx::Error> {
    let sql = decision_claim_sql(filter);
    let query = sqlx::query(&sql)
        .bind(lease.now_ms as f64)
        .bind(lease.limit)
        .bind(lease.owner_id)
        .bind(lease.lease_expires_at_ms as f64);
    let rows = if let Some(org_id) = org_id {
        query.bind(org_id).fetch_all(executor).await?
    } else {
        query.fetch_all(executor).await?
    };
    rows.iter().map(decision_from_row).collect()
}

/// A start whose latest run still needs settling: it holds a completion
/// receipt, was left open, or ended without its start being acknowledged. A
/// failed run that was acknowledged leaves a retry, which would be a new run.
/// The run is chosen as `factory_open_runs::lock_kickoff_run` chooses it for
/// the attempt this claim is about to issue.
const EXECUTED_START: &str = "message IS NOT NULL AND EXISTS (
        SELECT 1 FROM (
            SELECT r.end_reason, candidate.attempt
            FROM factory_open_runs r
            CROSS JOIN LATERAL (SELECT substr(r.kickoff_id,
                length('factory-kickoff:' || factory_pending_starts.id::text) + 2) AS suffix) s
            CROSS JOIN LATERAL (SELECT CASE WHEN suffix ~ '^[1-9][0-9]{0,9}$'
                THEN suffix::bigint END AS attempt) candidate
            WHERE starts_with(r.kickoff_id, 'factory-kickoff:' || factory_pending_starts.id::text || ':')
              AND r.org_id = factory_pending_starts.org_id
              AND r.factory_project_id = factory_pending_starts.factory_project_id
              AND r.binding_id = factory_pending_starts.binding_id
              AND candidate.attempt <= factory_pending_starts.attempts + 1
            ORDER BY candidate.attempt DESC LIMIT 1
        ) latest
        WHERE latest.end_reason IS DISTINCT FROM 'error'
           OR latest.attempt = factory_pending_starts.attempts + 1)";

/// A decision whose registered start has finished, so only its own outcome
/// remains to be written.
const EXECUTED_DECISION: &str = "EXISTS (
        SELECT 1 FROM factory_pending_starts s
        WHERE s.org_id = factory_deferred_decisions.org_id
          AND s.factory_project_id = factory_deferred_decisions.factory_project_id
          AND s.kickoff_key = 'decision:' || factory_deferred_decisions.id::text
              || ':' || factory_deferred_decisions.delivery_generation::text
          AND s.status IN ('sent', 'failed'))";

fn pending_start_claim_sql(filter: &str) -> String {
    format!(
        "WITH picked AS (
            SELECT id FROM factory_pending_starts
            WHERE {CLAIMABLE} AND {filter}
              AND CASE WHEN {EXECUTED_START} THEN true ELSE NOT EXISTS (
                  SELECT 1 FROM factory_run_bindings b
                  WHERE b.id::text = factory_pending_starts.binding_id
                    AND b.org_id = factory_pending_starts.org_id
                    AND b.factory_project_id = factory_pending_starts.factory_project_id
                    AND factory_planning_blocks_claim(b.org_id, b.factory_project_id, b.work_item_id)
              ) END
            ORDER BY created_at ASC
            LIMIT $2
            FOR UPDATE SKIP LOCKED
        ), updated AS (
            UPDATE factory_pending_starts AS p
            SET status = 'leased', attempts = p.attempts + 1, claim_generation = p.claim_generation + 1,
                lease_owner = {lease_owner},
                lease_expires_at = clock_timestamp() + greatest(
                    to_timestamp($4::float8 / 1000::float8) - to_timestamp($1::float8 / 1000::float8),
                    interval '0 seconds'
                ),
                updated_at = to_timestamp($1::float8 / 1000::float8)
            FROM picked
            WHERE p.id = picked.id
            RETURNING p.*
        )
        SELECT {PENDING_START_COLUMNS} FROM updated ORDER BY created_at ASC",
        lease_owner = "$3::text || ':' || (p.attempts + 1)::text || ':' || (p.claim_generation + 1)::text || ':' || gen_random_uuid()::text",
    )
}

pub(super) async fn claim_starts<'e, E: PgExecutor<'e>>(
    executor: E,
    claim: LeaseClaim<'_>,
    filter: &str,
    org_id: Option<&str>,
) -> Result<Vec<PendingStartRow>, sqlx::Error> {
    let sql = pending_start_claim_sql(filter);
    let query = sqlx::query(&sql)
        .bind(claim.now_ms as f64)
        .bind(claim.limit)
        .bind(claim.owner_id)
        .bind(claim.lease_expires_at_ms as f64);
    let rows = if let Some(org_id) = org_id {
        query.bind(org_id).fetch_all(executor).await?
    } else {
        query.fetch_all(executor).await?
    };
    rows.iter().map(pending_start_from_row).collect()
}

/// Claims run on any executor so a dispatch cycle can lease every stage inside one
/// transaction and roll all of them back together.
pub async fn claim_deferred_decisions<'e, E: PgExecutor<'e>>(
    executor: E,
    claim: DecisionClaim<'_>,
) -> Result<Vec<DeferredDecisionRow>, sqlx::Error> {
    claim_decisions(executor, claim.lease, &lane_predicate(claim.lane), None).await
}

pub(super) const SUPPORTED: &str = "((decision->>'type' = 'invokeSkill' AND work_item_id IS NOT NULL) \
    OR (decision->>'type' = 'sendMessage' AND work_item_id IS NOT NULL \
    AND idempotency_key NOT LIKE 'factory-stage:%' \
    AND idempotency_key NOT LIKE 'intake-route-again:%' \
    AND decision->>'idleBehavior' IS DISTINCT FROM 'persist' \
    AND COALESCE(decision->>'prepareBinding', 'false') <> 'true'))";

pub async fn claim_supported_decisions<'e, E: PgExecutor<'e>>(
    executor: E,
    claim: DecisionClaim<'_>,
    org_id: Option<&str>,
) -> Result<Vec<DeferredDecisionRow>, sqlx::Error> {
    let organization = if org_id.is_some() { "org_id = $5" } else { "TRUE" };
    let filter = format!("{} AND {organization} AND {SUPPORTED}", lane_predicate(claim.lane));
    claim_decisions(executor, claim.lease, &filter, org_id).await
}

/// Decisions that only need the outcome of a finished start written back.
pub(crate) async fn claim_executed_decisions<'e, E: PgExecutor<'e>>(
    executor: E,
    claim: DecisionClaim<'_>,
    org_id: Option<&str>,
    supported_only: bool,
) -> Result<Vec<DeferredDecisionRow>, sqlx::Error> {
    let supported = if supported_only { SUPPORTED } else { "TRUE" };
    let organization = if org_id.is_some() { "org_id = $5" } else { "TRUE" };
    let filter = format!(
        "{} AND {organization} AND {supported} AND {EXECUTED_DECISION}",
        lane_predicate(claim.lane)
    );
    claim_decisions(executor, claim.lease, &filter, org_id).await
}

pub async fn claim_gitlab_authoring(
    pool: &PgPool,
    lease: LeaseClaim<'_>,
    org_id: Option<&str>,
) -> Result<Vec<DeferredDecisionRow>, sqlx::Error> {
    let filter = "work_item_id IS NOT NULL \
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
    let organization = if org_id.is_some() { "org_id = $5" } else { "TRUE" };
    claim_decisions(pool, lease, &format!("{organization} AND ({filter})"), org_id).await
}

pub async fn claim_pending_starts<'e, E: PgExecutor<'e>>(
    executor: E,
    claim: LeaseClaim<'_>,
) -> Result<Vec<PendingStartRow>, sqlx::Error> {
    claim_starts(executor, claim, "TRUE", None).await
}

pub async fn claim_pending_starts_for_org<'e, E: PgExecutor<'e>>(
    executor: E,
    claim: LeaseClaim<'_>,
    org_id: &str,
) -> Result<Vec<PendingStartRow>, sqlx::Error> {
    let filter = "org_id = $5 AND message IS NOT NULL";
    claim_starts(executor, claim, filter, Some(org_id)).await
}

/// Starts whose latest run already executed and still needs settling.
pub(crate) async fn claim_executed_starts<'e, E: PgExecutor<'e>>(
    executor: E,
    claim: LeaseClaim<'_>,
    org_id: Option<&str>,
) -> Result<Vec<PendingStartRow>, sqlx::Error> {
    let org = if org_id.is_some() {
        "org_id = $5"
    } else {
        "TRUE"
    };
    claim_starts(
        executor,
        claim,
        &format!("{org} AND {EXECUTED_START}"),
        org_id,
    )
    .await
}

const RENEW_DECISION: &str = "UPDATE factory_deferred_decisions
    SET lease_expires_at = clock_timestamp() + greatest(($7::float8 - $8::float8) * interval '1 millisecond', interval '0 seconds'),
        updated_at = to_timestamp($8::float8 / 1000::float8)
    WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
      AND status = 'leased' AND lease_owner = $4
      AND claim_generation = $5 AND delivery_generation = $6
      AND lease_expires_at > clock_timestamp();";

const RENEW_PENDING_START: &str = "UPDATE factory_pending_starts
    SET lease_expires_at = clock_timestamp() + greatest(($6::float8 - $7::float8) * interval '1 millisecond', interval '0 seconds'),
        updated_at = to_timestamp($7::float8 / 1000::float8)
    WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
      AND status = 'leased' AND lease_owner = $4
      AND claim_generation = $5
      AND lease_expires_at > clock_timestamp()";

pub async fn renew_deferred_decision(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    lease_expires_at_ms: i64,
    now_ms: i64,
) -> Result<bool, sqlx::Error> {
    renew(
        pool,
        RENEW_DECISION,
        identity,
        lease_expires_at_ms,
        now_ms,
        true,
    )
    .await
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
        false,
    )
    .await
}

pub async fn defer_pending_start(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    available_at_ms: i64,
    now_ms: i64,
) -> Result<bool, sqlx::Error> {
    let Some(generation) = pending_lease_claim_generation(identity.owner_id) else {
        return Ok(false);
    };
    let result = sqlx::query(
        "UPDATE factory_pending_starts
         SET status = 'pending', attempts = GREATEST(0, attempts - 1),
             available_at = to_timestamp($6::float8 / 1000.0),
             lease_owner = NULL, lease_expires_at = NULL,
             updated_at = to_timestamp($7::float8 / 1000.0)
         WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
           AND status = 'leased' AND lease_owner = $4 AND claim_generation = $5
           AND lease_expires_at > clock_timestamp()",
    )
    .bind(identity.id)
    .bind(identity.org_id)
    .bind(identity.factory_project_id)
    .bind(identity.owner_id)
    .bind(generation)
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
    deferred: bool,
) -> Result<bool, sqlx::Error> {
    let mut query = sqlx::query(sql)
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id);
    if deferred {
        let Some((generation, delivery_generation)) = deferred_lease_generations(identity.owner_id)
        else {
            return Ok(false);
        };
        query = query
            .bind(generation)
            .bind(delivery_generation)
            .bind(lease_expires_at_ms as f64)
            .bind(now_ms as f64);
    } else {
        let Some(generation) = pending_lease_claim_generation(identity.owner_id) else {
            return Ok(false);
        };
        query = query
            .bind(generation)
            .bind(lease_expires_at_ms as f64)
            .bind(now_ms as f64);
    }
    let result = query.execute(pool).await?;
    Ok(result.rows_affected() == 1)
}

async fn settle_decision(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    status: &str,
    now_ms: i64,
) -> Result<Option<DeferredDecisionRow>, sqlx::Error> {
    let Some((generation, delivery_generation)) = deferred_lease_generations(identity.owner_id)
    else {
        return Ok(None);
    };
    let sql = format!(
        "UPDATE factory_deferred_decisions
        SET status = $7, lease_owner = NULL, lease_expires_at = NULL,
            completed_at = to_timestamp($8::float8 / 1000::float8),
            updated_at = to_timestamp($8::float8 / 1000::float8)
        WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
          AND status = 'leased' AND lease_owner = $4
          AND claim_generation = $5 AND delivery_generation = $6
          AND lease_expires_at > clock_timestamp()
        RETURNING {DECISION_COLUMNS}"
    );
    sqlx::query(&sql)
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(generation)
        .bind(delivery_generation)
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
    let Some((generation, delivery_generation)) = deferred_lease_generations(identity.owner_id)
    else {
        return Ok(None);
    };
    let sql = format!(
        "UPDATE factory_deferred_decisions
        SET status = 'pending', attempts = GREATEST(0, attempts - 1),
            available_at = to_timestamp($7::float8 / 1000::float8),
            lease_owner = NULL, lease_expires_at = NULL,
            updated_at = to_timestamp($8::float8 / 1000::float8)
        WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
          AND status = 'leased' AND lease_owner = $4
          AND claim_generation = $5 AND delivery_generation = $6
          AND lease_expires_at > clock_timestamp()
        RETURNING {DECISION_COLUMNS}"
    );
    sqlx::query(&sql)
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(generation)
        .bind(delivery_generation)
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
    let Some((generation, delivery_generation)) = deferred_lease_generations(identity.owner_id)
    else {
        return Ok(None);
    };
    let sql = format!(
        "UPDATE factory_deferred_decisions
        SET status = 'proposed', attempts = 0, lease_owner = NULL, lease_expires_at = NULL,
            updated_at = to_timestamp($7::float8 / 1000::float8)
        WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
          AND status = 'leased' AND lease_owner = $4
          AND claim_generation = $5 AND delivery_generation = $6
          AND lease_expires_at > clock_timestamp()
        RETURNING {DECISION_COLUMNS}"
    );
    sqlx::query(&sql)
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(generation)
        .bind(delivery_generation)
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
    let Some((generation, delivery_generation)) = deferred_lease_generations(identity.owner_id)
    else {
        return Ok(None);
    };
    let sql = format!(
        "UPDATE factory_deferred_decisions
        SET status = CASE WHEN $7::bool THEN 'failed' ELSE 'retry' END,
            delivery_generation = delivery_generation
                + CASE WHEN NOT $7::bool AND $8::bool THEN 1 ELSE 0 END,
            available_at = to_timestamp($9::float8 / 1000::float8),
            lease_owner = NULL, lease_expires_at = NULL,
            last_error = $10, failure_code = $11,
            completed_at = CASE WHEN $7::bool THEN to_timestamp($12::float8 / 1000::float8) END,
            failure_occurrence = failure_occurrence + CASE WHEN $7::bool THEN 1 ELSE 0 END,
            updated_at = to_timestamp($12::float8 / 1000::float8)
        WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
          AND status = 'leased' AND lease_owner = $4
          AND claim_generation = $5 AND delivery_generation = $6
          AND lease_expires_at > clock_timestamp()
        RETURNING {DECISION_COLUMNS}"
    );
    sqlx::query(&sql)
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(generation)
        .bind(delivery_generation)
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
    let Some(generation) = pending_lease_claim_generation(identity.owner_id) else {
        return Ok(None);
    };
    let sql = format!(
        "UPDATE factory_pending_starts
        SET status = 'sent', lease_owner = NULL, lease_expires_at = NULL,
            failure_code = NULL, last_error = NULL,
            updated_at = to_timestamp($6::float8 / 1000::float8)
        WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
          AND status = 'leased' AND lease_owner = $4 AND claim_generation = $5
          AND lease_expires_at > clock_timestamp()
        RETURNING {PENDING_START_COLUMNS}"
    );
    let mut tx = pool.begin().await?;
    let row = sqlx::query(&sql)
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(generation)
        .bind(now_ms as f64)
        .fetch_optional(&mut *tx)
        .await?;
    if row.is_some() {
        end_attempts_in(&mut tx, identity.id).await?;
    }
    tx.commit().await?;
    row.as_ref().map(pending_start_from_row).transpose()
}

#[derive(Clone, Copy)]
pub enum PendingClaimUpdate<'a> {
    Renew {
        until_ms: i64,
    },
    Defer {
        until_ms: i64,
    },
    Complete,
    Fail {
        terminal: bool,
        retry_at_ms: i64,
        run_attempt: i64,
        failure_code: &'static str,
        last_error: &'a str,
    },
}

pub async fn begin_claim_transaction(
    pool: &PgPool,
) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "SELECT set_config('lock_timeout', '1s', true),
                        set_config('statement_timeout', '3s', true),
                        set_config('idle_in_transaction_session_timeout', '5s', true)",
    )
    .execute(&mut *tx)
    .await?;
    Ok(tx)
}

pub async fn update_pending_claim(
    tx: &mut Transaction<'_, Postgres>,
    lease: LeaseIdentity<'_>,
    binding_id: &str,
    attempt: i64,
    update: PendingClaimUpdate<'_>,
) -> Result<bool, sqlx::Error> {
    let (status, next_attempt, until_ms, failure_code, last_error) = match update {
        PendingClaimUpdate::Renew { until_ms } => ("leased", attempt, Some(until_ms), None, None),
        PendingClaimUpdate::Defer { until_ms } => (
            "pending",
            attempt.saturating_sub(1).max(0),
            Some(until_ms),
            None,
            None,
        ),
        PendingClaimUpdate::Complete => ("sent", attempt, None, None, None),
        PendingClaimUpdate::Fail {
            terminal,
            retry_at_ms,
            run_attempt,
            failure_code,
            last_error,
        } => (
            if terminal { "failed" } else { "retry" },
            run_attempt,
            Some(retry_at_ms),
            Some(failure_code),
            Some(last_error),
        ),
    };
    let Some(generation) = pending_lease_claim_generation(lease.owner_id) else {
        return Ok(false);
    };

    let result = sqlx::query(
        "UPDATE factory_pending_starts
         SET status = $7::text, attempts = $8::bigint::integer, updated_at = clock_timestamp(),
             failure_code = CASE WHEN $7 IN ('pending', 'leased', 'sent') THEN NULL WHEN $7 IN ('retry', 'failed') THEN $11 ELSE failure_code END,
             last_error = CASE WHEN $7 IN ('pending', 'leased', 'sent') THEN NULL WHEN $7 IN ('retry', 'failed') THEN $12 ELSE last_error END,
             lease_owner = CASE WHEN $7 = 'leased' THEN lease_owner END,
             lease_expires_at = CASE WHEN $7 = 'leased' THEN greatest(to_timestamp($9::float8 / 1000.0), clock_timestamp()) END,
             available_at = CASE WHEN $7 IN ('pending', 'retry', 'failed')
                             THEN to_timestamp($9::float8 / 1000.0) ELSE available_at END
         WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
           AND lease_owner = $4 AND binding_id = $5 AND attempts::bigint = $6
           AND claim_generation = $10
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
    .bind(generation)
    .bind(failure_code)
    .bind(last_error)
    .execute(&mut **tx)
    .await?;
    let updated = result.rows_affected() == 1;
    if updated && matches!(status, "sent" | "failed") {
        end_attempts_in(tx, lease.id).await?;
    }
    Ok(updated)
}

pub async fn fail_pending_start(
    pool: &PgPool,
    identity: LeaseIdentity<'_>,
    failure: PendingStartFailure<'_>,
) -> Result<Option<PendingStartRow>, sqlx::Error> {
    let Some(generation) = pending_lease_claim_generation(identity.owner_id) else {
        return Ok(None);
    };
    let sql = format!(
        "UPDATE factory_pending_starts
        SET status = CASE WHEN $6::bool THEN 'failed' ELSE 'retry' END,
            available_at = to_timestamp($7::float8 / 1000::float8),
            lease_owner = NULL, lease_expires_at = NULL,
            failure_code = $9, last_error = $10,
            updated_at = to_timestamp($8::float8 / 1000::float8)
        WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
          AND status = 'leased' AND lease_owner = $4 AND claim_generation = $5
          AND lease_expires_at > clock_timestamp()
        RETURNING {PENDING_START_COLUMNS}"
    );
    let mut tx = pool.begin().await?;
    let row = sqlx::query(&sql)
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(generation)
        .bind(failure.terminal)
        .bind(failure.available_at_ms as f64)
        .bind(failure.now_ms as f64)
        .bind(failure.failure_code)
        .bind(failure.last_error)
        .fetch_optional(&mut *tx)
        .await?;
    if failure.terminal && row.is_some() {
        end_attempts_in(&mut tx, identity.id).await?;
    }
    tx.commit().await?;
    row.as_ref().map(pending_start_from_row).transpose()
}

pub async fn next_claimable_at_ms(pool: &PgPool) -> Result<Option<i64>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT (extract(epoch from min(due_at)) * 1000)::float8 AS next_ms FROM (
            SELECT greatest(d.available_at, h.until_date::timestamp AT TIME ZONE 'UTC') AS due_at
            FROM factory_deferred_decisions d
            LEFT JOIN factory_planning_deferrals h ON h.org_id=d.org_id AND h.factory_project_id=d.factory_project_id
              AND h.work_item_id=factory_planning_item_id(d.org_id,d.factory_project_id,d.work_item_id)
              AND h.ended_at IS NULL AND d.decision->>'type'='invokeSkill'
            WHERE d.status IN ('pending', 'retry') AND (h.id IS NULL OR h.until_date IS NOT NULL)
            UNION ALL
            SELECT lease_expires_at FROM factory_deferred_decisions WHERE status = 'leased'
            UNION ALL
            SELECT greatest(p.available_at, h.until_date::timestamp AT TIME ZONE 'UTC') FROM factory_pending_starts p
            LEFT JOIN factory_run_bindings b ON b.id::text=p.binding_id AND b.org_id=p.org_id AND b.factory_project_id=p.factory_project_id
            LEFT JOIN factory_planning_deferrals h ON h.org_id=p.org_id AND h.factory_project_id=p.factory_project_id
              AND h.work_item_id=factory_planning_item_id(b.org_id,b.factory_project_id,b.work_item_id) AND h.ended_at IS NULL
            WHERE p.status IN ('pending', 'retry') AND (h.id IS NULL OR h.until_date IS NOT NULL)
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

fn claim_generation_from_row(row: &PgRow) -> Result<u64, sqlx::Error> {
    u64::try_from(row.try_get::<i64, _>("claim_generation")?)
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))
}

fn validate_deferred_owner(row: &PgRow, generation: u64) -> Result<(), sqlx::Error> {
    if let Some(owner) = row.try_get::<Option<String>, _>("lease_owner")? {
        let (supplied_claim, supplied_delivery) = deferred_lease_generations(&owner)
            .ok_or_else(|| sqlx::Error::Protocol("invalid deferred lease token".to_owned()))?;
        let stored_delivery = i64::from(row.try_get::<i32, _>("delivery_generation")?);
        let supplied_claim = u64::try_from(supplied_claim)
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        if !guards::current(generation, supplied_claim) || supplied_delivery != stored_delivery {
            return Err(sqlx::Error::Protocol(
                "deferred lease token does not match stored generations".to_owned(),
            ));
        }
    }
    Ok(())
}

fn validate_pending_owner(row: &PgRow, generation: u64) -> Result<(), sqlx::Error> {
    if let Some(owner) = row.try_get::<Option<String>, _>("lease_owner")? {
        let supplied = pending_lease_claim_generation(&owner)
            .ok_or_else(|| sqlx::Error::Protocol("invalid pending lease token".to_owned()))?;
        let supplied =
            u64::try_from(supplied).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        if !guards::current(generation, supplied) {
            return Err(sqlx::Error::Protocol(
                "pending lease token does not match stored generation".to_owned(),
            ));
        }
    }
    Ok(())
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
        claim_generation: {
            let generation = claim_generation_from_row(row)?;
            validate_deferred_owner(row, generation)?;
            generation
        },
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
        claim_generation: {
            let generation = claim_generation_from_row(row)?;
            validate_pending_owner(row, generation)?;
            generation
        },
        available_at_ms: required_ms(row, "available_at_ms")?,
        lease_owner: row.try_get("lease_owner")?,
        lease_expires_at_ms: optional_ms(row, "lease_expires_at_ms")?,
        failure_code: row.try_get("failure_code")?,
        last_error: row.try_get("last_error")?,
        created_at_ms: required_ms(row, "created_at_ms")?,
        updated_at_ms: required_ms(row, "updated_at_ms")?,
    })
}

#[cfg(test)]
mod lease_token_tests {
    use super::{
        claim_generation, deferred_lease_generations, delivery_generation,
        pending_lease_claim_generation,
    };

    #[test]
    fn parses_generation_fields_with_colon_rich_owners() {
        let deferred = "worker:region:shard:1:7:2:550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(
            claim_generation(deferred).map(|generation| generation.get()),
            Some(2)
        );
        assert_eq!(
            delivery_generation(deferred).map(|generation| generation.get()),
            Some(7)
        );
        assert_eq!(deferred_lease_generations(deferred), Some((2, 7)));

        let pending = "worker:region:shard:1:3:550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(
            claim_generation(pending).map(|generation| generation.get()),
            Some(3)
        );
        assert_eq!(pending_lease_claim_generation(pending), Some(3));
        assert_eq!(deferred_lease_generations(pending), None);

        let numeric_delimited_owner = "worker:region:7:3:550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(
            claim_generation(numeric_delimited_owner).map(|generation| generation.get()),
            Some(3)
        );
        assert_eq!(
            pending_lease_claim_generation(numeric_delimited_owner),
            Some(3)
        );
        assert_eq!(delivery_generation(numeric_delimited_owner), None);
    }

    #[test]
    fn accepts_a_pending_token_whose_owner_looks_like_a_truncated_deferred_token() {
        let pending = "owner:1:1:550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(
            claim_generation(pending).map(|generation| generation.get()),
            Some(1)
        );
        assert_eq!(pending_lease_claim_generation(pending), Some(1));
        assert_eq!(deferred_lease_generations(pending), None);
    }

    #[test]
    fn pending_numeric_owner_suffix_uses_pending_claim_context() {
        let pending = "owner:1:1:2:550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(pending_lease_claim_generation(pending), Some(2));
        assert_eq!(
            claim_generation(pending).map(|generation| generation.get()),
            Some(2)
        );
    }

    #[test]
    fn rejects_malformed_fields_without_casting_them() {
        for token in [
            "owner:1:bad:2:550e8400-e29b-41d4-a716-446655440000",
            "owner:1:1:0:550e8400-e29b-41d4-a716-446655440000",
            "owner:not-a-number:1:550e8400-e29b-41d4-a716-446655440000",
            "owner:1:bad:550e8400-e29b-41d4-a716-446655440000",
            "owner:1:1:18446744073709551616:550e8400-e29b-41d4-a716-446655440000",
            "owner:1:1:9223372036854775808:550e8400-e29b-41d4-a716-446655440000",
            "owner:1:1:1:",
            "owner:1:1:1",
            "owner:1:1:1:550e8400-e29b-41d4-a716-44665544000",
        ] {
            assert_eq!(claim_generation(token), None, "unexpectedly parsed {token}");
            assert_eq!(
                delivery_generation(token),
                None,
                "unexpectedly parsed {token}"
            );
            assert_eq!(deferred_lease_generations(token), None);
            assert_eq!(pending_lease_claim_generation(token), None);
        }

        let noncanonical_nonce = "owner:1:1:1:550E8400-E29B-41D4-A716-446655440000";
        assert_eq!(claim_generation(noncanonical_nonce), None);
        assert_eq!(delivery_generation(noncanonical_nonce), None);
        assert_eq!(deferred_lease_generations(noncanonical_nonce), None);
        assert_eq!(pending_lease_claim_generation(noncanonical_nonce), None);
        for malformed_deferred in [
            "owner:0:1:1:550e8400-e29b-41d4-a716-446655440000",
            "owner:01:1:1:550e8400-e29b-41d4-a716-446655440000",
            "owner:+1:1:1:550e8400-e29b-41d4-a716-446655440000",
            "owner:2147483648:1:1:550e8400-e29b-41d4-a716-446655440000",
        ] {
            assert_eq!(
                deferred_lease_generations(malformed_deferred),
                None,
                "unexpectedly parsed deferred token {malformed_deferred}"
            );
            assert_eq!(
                pending_lease_claim_generation(malformed_deferred),
                Some(1),
                "valid colon-rich pending owner was rejected: {malformed_deferred}"
            );
            assert_eq!(
                claim_generation(malformed_deferred).map(|generation| generation.get()),
                Some(1),
                "valid pending token was rejected: {malformed_deferred}"
            );
        }

        let zero_delivery = "worker:region:1:0:1:550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(
            delivery_generation(zero_delivery).map(|generation| generation.get()),
            Some(0)
        );
        assert_eq!(deferred_lease_generations(zero_delivery), Some((1, 0)));
        assert_eq!(
            claim_generation("owner:1:0:550e8400-e29b-41d4-a716-446655440000"),
            None
        );
        assert_eq!(
            pending_lease_claim_generation("owner:1:0:550e8400-e29b-41d4-a716-446655440000"),
            None
        );
    }
}
