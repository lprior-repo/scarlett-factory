use chrono::{DateTime, Utc};
use scarlett_core::failure::FailureClass;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres, Transaction};

use crate::fleet_config::RouteTier;
use crate::pg::factory_open_runs::FactoryOpenRun;

/// The largest value `scarlett.event.cost_usd`, a `numeric(14, 6)`, can hold.
const MAX_COST_USD: f64 = 99_999_999.999_999;

#[derive(Debug, thiserror::Error)]
pub enum EventError {
    #[error("time {0} ms is outside the range a timestamp can hold")]
    InvalidTime(i64),
    #[error("a failure class can only be recorded on a run that ended in error")]
    FailureWithoutError,
    #[error("usage must not be negative")]
    NegativeUsage,
    #[error("cost is too large for the event store")]
    UnstorableCost,
    #[error("conflicting audit identity for {0}")]
    AuditConflict(String),
    #[error("invalid completion receipt for {0}")]
    InvalidReceipt(String),
    #[error("event store write failed: {0}")]
    Store(#[from] sqlx::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEndWrite {
    Fresh,
    PreserveExisting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run<'a> {
    pub run_id: &'a str,
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub work_item_id: &'a str,
    pub role: &'a str,
    pub attempt: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    Complete,
    Error,
    Interrupted,
}

impl RunOutcome {
    pub fn code(self) -> &'static str {
        match self {
            RunOutcome::Complete => "complete",
            RunOutcome::Error => "error",
            RunOutcome::Interrupted => "interrupted",
        }
    }

    pub fn from_reason(reason: &str) -> Option<RunOutcome> {
        match reason {
            "complete" => Some(RunOutcome::Complete),
            "error" => Some(RunOutcome::Error),
            "interrupted" => Some(RunOutcome::Interrupted),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Usage {
    pub tokens: Option<i64>,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RunEnd<'a> {
    pub outcome: RunOutcome,
    pub failure: Option<FailureClass>,
    pub model: Option<&'a str>,
    pub usage: Option<Usage>,
    pub allowance_spent: bool,
}

impl RunEnd<'_> {
    pub fn check(&self) -> Result<(), EventError> {
        if self.failure.is_some() && self.outcome != RunOutcome::Error {
            return Err(EventError::FailureWithoutError);
        }
        match self.usage {
            Some(usage)
                if usage.tokens.is_some_and(|tokens| tokens < 0)
                    || usage
                        .cost_usd
                        .is_some_and(|cost| cost.is_nan() || cost < 0.0) =>
            {
                Err(EventError::NegativeUsage)
            }
            Some(usage) if usage.cost_usd.is_some_and(|cost| cost > MAX_COST_USD) => {
                Err(EventError::UnstorableCost)
            }
            _ => Ok(()),
        }
    }
}

pub async fn record_run_history(
    transaction: &mut Transaction<'_, Postgres>,
    run: &FactoryOpenRun,
    at_ms: i64,
    end: Option<(&str, serde_json::Value)>,
) -> Result<(), EventError> {
    let mut target = json!({"type": "work_item", "id": run.work_item_id});
    if let Some(name) = run
        .work_item_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        target["name"] = json!(name);
    }
    let mut metadata = json!({
        "kickoffId": run.kickoff_id, "bindingId": run.binding_id, "role": run.role,
        "startedBy": run.started_by, "sessionId": run.session_id, "threadId": run.thread_id,
        "branch": run.branch,
    });
    let agent;
    let (action, actor, actor_type) = match end {
        Some((reason, usage)) => {
            metadata["reason"] = json!(reason);
            if let Some(started_at) = run.started_at {
                metadata["startedAt"] = json!(started_at);
            }
            metadata["usage"] = usage;
            agent = format!("agent:{}", run.thread_id);
            ("factory.run.ended", agent.as_str(), "agent")
        }
        None if run.started_by == "factory-rule-dispatcher" => {
            ("factory.run.started", run.started_by.as_str(), "system")
        }
        None => ("factory.run.started", run.started_by.as_str(), "user"),
    };
    let mut hash = Sha256::new();
    hash.update(b"scarlett.factory.run-history\0");
    hash.update(action);
    hash.update(run.kickoff_id.as_bytes());
    let digest = hash.finalize();
    let mut id = [0; 16];
    id.copy_from_slice(&digest[..16]);
    let id = uuid::Builder::from_custom_bytes(id).into_uuid().to_string();
    sqlx::query(
        "INSERT INTO audit_events
         (id, org_id, factory_project_id, actor_id, actor_type, action, targets, metadata, context, occurred_at)
         VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8, '{}'::jsonb, $9)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(&run.org_id)
    .bind(&run.factory_project_id)
    .bind(actor)
    .bind(actor_type)
    .bind(action)
    .bind(json!([target]))
    .bind(metadata)
    .bind(timestamp(at_ms)?)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

pub fn start_key(run_id: &str) -> String {
    format!("run:{run_id}:start")
}

pub fn end_key(run_id: &str) -> String {
    format!("run:{run_id}:end")
}

pub fn publish_key(run_id: &str) -> String {
    format!("run:{run_id}:publish")
}

fn timestamp(at_ms: i64) -> Result<DateTime<Utc>, EventError> {
    DateTime::from_timestamp_millis(at_ms).ok_or(EventError::InvalidTime(at_ms))
}

const INSERT_SQL: &str = "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, \
work_item_id, run_id, role, attempt, outcome, failure_class, model, tokens, cost_usd, detail) \
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14::float8::numeric, $15) \
ON CONFLICT (idem_key) DO NOTHING";

pub async fn record_run_start(
    pool: &PgPool,
    run: &Run<'_>,
    at_ms: i64,
    model: Option<&str>,
) -> Result<bool, EventError> {
    record_run_start_on(pool, run, at_ms, model, None).await
}

pub async fn failed_tries(
    pool: &PgPool,
    org_id: &str,
    factory_project_id: &str,
    work_item_id: &str,
    role: &str,
) -> Result<u32, EventError> {
    let failed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett.event WHERE kind = 'run_end' AND org_id = $1 \
         AND factory_project_id = $2 AND work_item_id = $3 AND role = $4 \
         AND outcome = 'error' AND failure_class = $5 AND id > COALESCE(( \
             SELECT max(id) FROM scarlett.event WHERE kind = 'run_end' AND org_id = $1 \
             AND factory_project_id = $2 AND work_item_id = $3 AND role = $4 \
             AND outcome = 'complete'), 0)",
    )
    .bind(org_id)
    .bind(factory_project_id)
    .bind(work_item_id)
    .bind(role)
    .bind(FailureClass::ModelCapability.code())
    .fetch_one(pool)
    .await?;
    Ok(u32::try_from(failed).unwrap_or(u32::MAX))
}

pub async fn local_gpu_failed_tries(
    pool: &PgPool, org: &str, project: &str, work: &str, role: &str,
) -> Result<u32, EventError> {
    let failed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (
            SELECT e.id FROM scarlett.event e
            LEFT JOIN scarlett.event start ON start.run_id=e.run_id AND start.kind='run_start'
                AND start.org_id=$1 AND start.factory_project_id=$2 AND start.work_item_id=$3 AND start.role=$4
            WHERE e.kind='run_end' AND e.org_id=$1 AND e.factory_project_id=$2
                AND (start.detail->>'routeTier'='cheap' OR (start.detail->>'routeTier' IS NULL AND EXISTS (
                    SELECT 1 FROM public.scarlett_fleet_reservations r WHERE r.reservation_id=e.run_id
                    AND r.project_id=$2 AND r.role=$4 AND r.model_tier='local_gpu')))
                AND e.work_item_id=$3 AND e.role=$4 AND e.outcome='error'
                AND e.id>COALESCE((SELECT max(done.id) FROM scarlett.event done
                    WHERE done.kind='run_end' AND done.org_id=$1 AND done.factory_project_id=$2
                        AND done.work_item_id=$3 AND done.role=$4 AND done.outcome='complete'),0)
            LIMIT 4294967295
        ) AS attempts",
    ).bind(org).bind(project).bind(work).bind(role).fetch_one(pool).await?;
    u32::try_from(failed).map_err(|_| EventError::Store(sqlx::Error::Protocol("invalid attempt count".into())))
}

pub struct RouteAudit {
    pub variant: RouteTier,
    pub tier: Option<scarlett_types::Tier>,
    pub model: String,
    pub reason: &'static str,
    pub failed_tries: u32,
    pub cheap_limit: u32,
}

pub async fn audit_run_start(
    tx: &mut Transaction<'_, Postgres>,
    run: &Run<'_>,
    at_ms: i64,
    route: Option<RouteAudit>,
) -> Result<(), EventError> {
    if record_run_start_on(&mut **tx, run, at_ms, None, route).await? {
        Ok(())
    } else {
        Err(EventError::AuditConflict(run.run_id.to_owned()))
    }
}

async fn record_run_start_on<'e>(
    executor: impl PgExecutor<'e>,
    run: &Run<'_>,
    at_ms: i64,
    model: Option<&str>,
    route: Option<RouteAudit>,
) -> Result<bool, EventError> {
    let at = timestamp(at_ms)?;
    let done = sqlx::query(INSERT_SQL)
        .bind(start_key(run.run_id))
        .bind("run_start")
        .bind(at)
        .bind(run.org_id)
        .bind(run.factory_project_id)
        .bind(run.work_item_id)
        .bind(run.run_id)
        .bind(run.role)
        .bind(run.attempt)
        .bind(None::<&str>)
        .bind(None::<&str>)
        .bind(route.as_ref().map(|audit| audit.model.as_str()).or(model))
        .bind(None::<i64>)
        .bind(None::<f64>)
        .bind(route.as_ref().map_or_else(|| json!({}), |audit| json!({
            "tier": audit.variant.code(), "routeTier": audit.tier, "reason": audit.reason,
            "failedTries": audit.failed_tries, "cheapLimit": audit.cheap_limit,
        })))
        .execute(executor)
        .await?;
    Ok(done.rows_affected() == 1)
}

/// What a run pushed after the independent verifier accepted its tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Publish<'a> {
    pub kind: &'a str,
    pub repository: &'a str,
    pub branch: &'a str,
    pub commit: &'a str,
    pub tree: &'a str,
}

pub async fn record_publish(
    pool: &PgPool,
    run: &Run<'_>,
    at_ms: i64,
    publish: &Publish<'_>,
) -> Result<bool, EventError> {
    record_publish_on(pool, run, at_ms, publish).await
}

pub async fn record_publish_on<'e>(
    executor: impl PgExecutor<'e>,
    run: &Run<'_>,
    at_ms: i64,
    publish: &Publish<'_>,
) -> Result<bool, EventError> {
    let done = sqlx::query(
        "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, \
         work_item_id, run_id, role, attempt, detail) \
         VALUES ($1, 'publish', $2, $3, $4, $5, $6, $7, $8, $9) \
         ON CONFLICT (idem_key) DO NOTHING",
    )
    .bind(publish_key(run.run_id))
    .bind(timestamp(at_ms)?)
    .bind(run.org_id)
    .bind(run.factory_project_id)
    .bind(run.work_item_id)
    .bind(run.run_id)
    .bind(run.role)
    .bind(run.attempt)
    .bind(json!({
        "kind": publish.kind, "repository": publish.repository, "branch": publish.branch,
        "commit": publish.commit, "tree": publish.tree,
    }))
    .execute(executor)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn record_run_end(
    pool: &PgPool,
    run: &Run<'_>,
    at_ms: i64,
    end: &RunEnd<'_>,
) -> Result<bool, EventError> {
    record_run_end_on(pool, run, at_ms, end).await
}

async fn record_run_end_on<'e>(
    executor: impl PgExecutor<'e>,
    run: &Run<'_>,
    at_ms: i64,
    end: &RunEnd<'_>,
) -> Result<bool, EventError> {
    end.check()?;
    insert_run_end(executor, run, at_ms, end.outcome.code(), Some(end)).await
}

async fn insert_run_end<'e>(
    executor: impl PgExecutor<'e>,
    run: &Run<'_>,
    at_ms: i64,
    outcome: &str,
    end: Option<&RunEnd<'_>>,
) -> Result<bool, EventError> {
    let at = timestamp(at_ms)?;
    let usage = end.and_then(|end| end.usage);
    let done = sqlx::query(INSERT_SQL)
        .bind(end_key(run.run_id))
        .bind("run_end")
        .bind(at)
        .bind(run.org_id)
        .bind(run.factory_project_id)
        .bind(run.work_item_id)
        .bind(run.run_id)
        .bind(run.role)
        .bind(run.attempt)
        .bind(Some(outcome))
        .bind(end.and_then(|end| end.failure).map(FailureClass::code))
        .bind(end.and_then(|end| end.model))
        .bind(usage.and_then(|usage| usage.tokens))
        .bind(usage.and_then(|usage| usage.cost_usd))
        .bind(match end.filter(|end| end.outcome == RunOutcome::Error) {
            Some(end) => {
                use scarlett_core::controller_action::ControllerAction as Action;
                let action = if end.allowance_spent {
                    Action::RequestBudgetApproval
                } else {
                    end.failure.map_or(Action::InspectFailure, Action::for_failure)
                };
                json!({"controllerAction": action})
            }
            None => json!({}),
        })
        .execute(executor)
        .await?;
    Ok(done.rows_affected() == 1)
}

/// Ends a run whose provider call may or may not have happened. It is not a
/// `RunOutcome`, so no receipt or run row can claim it.
pub async fn audit_unknown_run_end(
    transaction: &mut Transaction<'_, Postgres>,
    run: &Run<'_>,
    at_ms: i64,
) -> Result<(), EventError> {
    if insert_run_end(&mut **transaction, run, at_ms, "unknown", None).await? {
        Ok(())
    } else {
        Err(EventError::AuditConflict(run.run_id.to_owned()))
    }
}

pub async fn audit_run_end(
    transaction: &mut Transaction<'_, Postgres>,
    run: &Run<'_>,
    at_ms: i64,
    end: &RunEnd<'_>,
    mode: RunEndWrite,
) -> Result<(), EventError> {
    let preserve_existing = mode == RunEndWrite::PreserveExisting;
    if preserve_existing && has_run_end(transaction, run).await? {
        return Ok(());
    }
    if record_run_end_on(&mut **transaction, run, at_ms, end).await?
        || (preserve_existing && has_run_end(transaction, run).await?)
    {
        return Ok(());
    }
    Err(EventError::AuditConflict(run.run_id.to_owned()))
}

async fn has_run_end(connection: &mut PgConnection, run: &Run<'_>) -> Result<bool, EventError> {
    let matched = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM scarlett.event WHERE idem_key = $1 AND kind = 'run_end'
          AND org_id = $2 AND factory_project_id = $3 AND work_item_id = $4
          AND run_id = $5 AND role = $6 AND attempt = $7)",
    )
    .bind(end_key(run.run_id))
    .bind(run.org_id)
    .bind(run.factory_project_id)
    .bind(run.work_item_id)
    .bind(run.run_id)
    .bind(run.role)
    .bind(run.attempt)
    .fetch_one(connection)
    .await?;
    Ok(matched)
}

#[derive(Debug)]
pub struct RunCompletion {
    pub owner_id: String,
    pub at_ms: i64,
    outcome: RunOutcome,
    model: Option<String>,
    failure: Option<FailureClass>,
    usage: Option<Usage>,
    allowance_spent: bool,
}

impl RunCompletion {
    pub fn end(&self) -> RunEnd<'_> {
        RunEnd {
            outcome: self.outcome,
            model: self.model.as_deref(),
            failure: self.failure,
            usage: self.usage,
            allowance_spent: self.allowance_spent,
        }
    }
}

pub async fn save_run_completion(
    transaction: &mut Transaction<'_, Postgres>,
    run_id: &str,
    owner_id: &str,
    at_ms: i64,
    end: &RunEnd<'_>,
) -> Result<(), EventError> {
    end.check()?;
    timestamp(at_ms)?;
    let inserted = sqlx::query(
        "INSERT INTO scarlett.kickoff_completion
         (run_id, owner_id, at_ms, outcome, model, failure_class, tokens, cost_usd,
          allowance_spent)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) ON CONFLICT (run_id) DO NOTHING",
    )
    .bind(run_id)
    .bind(owner_id)
    .bind(at_ms)
    .bind(end.outcome.code())
    .bind(end.model)
    .bind(end.failure.map(FailureClass::code))
    .bind(end.usage.and_then(|usage| usage.tokens))
    .bind(end.usage.and_then(|usage| usage.cost_usd))
    .bind(end.allowance_spent)
    .execute(&mut **transaction)
    .await?;
    if inserted.rows_affected() == 1
        || same_receipt(transaction, run_id, owner_id, at_ms, end).await?
    {
        return Ok(());
    }
    Err(EventError::InvalidReceipt(run_id.to_owned()))
}

async fn same_receipt(
    connection: &mut PgConnection,
    run_id: &str,
    owner_id: &str,
    at_ms: i64,
    end: &RunEnd<'_>,
) -> Result<bool, EventError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM scarlett.kickoff_completion
         WHERE run_id = $1 AND owner_id = $2 AND at_ms = $3 AND outcome = $4
           AND model IS NOT DISTINCT FROM $5 AND failure_class IS NOT DISTINCT FROM $6
           AND tokens IS NOT DISTINCT FROM $7 AND cost_usd IS NOT DISTINCT FROM $8
           AND allowance_spent = $9)",
    )
    .bind(run_id)
    .bind(owner_id)
    .bind(at_ms)
    .bind(end.outcome.code())
    .bind(end.model)
    .bind(end.failure.map(FailureClass::code))
    .bind(end.usage.and_then(|usage| usage.tokens))
    .bind(end.usage.and_then(|usage| usage.cost_usd))
    .bind(end.allowance_spent)
    .fetch_one(connection)
    .await?)
}

type CompletionRow = (
    String,
    i64,
    String,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<f64>,
    bool,
);

pub async fn delete_run_completion(
    transaction: &mut Transaction<'_, Postgres>,
    run_id: &str,
) -> Result<bool, EventError> {
    let deleted = sqlx::query("DELETE FROM scarlett.kickoff_completion WHERE run_id = $1")
        .bind(run_id)
        .execute(&mut **transaction)
        .await?;
    Ok(deleted.rows_affected() == 1)
}

pub async fn lock_run_completion(
    transaction: &mut Transaction<'_, Postgres>,
    run_id: &str,
) -> Result<Option<RunCompletion>, EventError> {
    let row = sqlx::query_as::<_, CompletionRow>(
        "SELECT owner_id, at_ms, outcome, model, failure_class, tokens, cost_usd,
                allowance_spent
         FROM scarlett.kickoff_completion WHERE run_id = $1 FOR UPDATE",
    )
    .bind(run_id)
    .fetch_optional(&mut **transaction)
    .await?;
    let Some(row) = row else { return Ok(None) };
    parse_completion(run_id, row)
}

fn parse_completion(run_id: &str, row: CompletionRow) -> Result<Option<RunCompletion>, EventError> {
    let (owner_id, at_ms, outcome, model, failure, tokens, cost_usd, allowance_spent) = row;
    let invalid = || EventError::InvalidReceipt(run_id.to_owned());
    let outcome = RunOutcome::from_reason(&outcome).ok_or_else(invalid)?;
    let failure = failure
        .as_deref()
        .map(|code| FailureClass::from_code(code).ok_or_else(invalid))
        .transpose()?;
    Ok(Some(RunCompletion {
        owner_id,
        at_ms,
        outcome,
        model,
        failure,
        usage: (tokens.is_some() || cost_usd.is_some()).then_some(Usage { tokens, cost_usd }),
        allowance_spent,
    }))
}
