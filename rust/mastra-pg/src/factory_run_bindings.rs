use std::collections::{HashMap, HashSet};
use std::future::Future;

use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunBinding {
    pub id: String,
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub role: String,
    pub thread_id: String,
    pub resource_id: String,
    pub session_id: String,
    pub branch: String,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalRunBindingRecord {
    pub id: String,
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub role: String,
    pub thread_id: String,
    pub resource_id: String,
    pub session_id: String,
    pub branch: String,
    pub status: String,
    pub created_at_ms: i64,
    pub revoked_at_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunBindingWorkItems<'a> {
    All,
    One(&'a str),
    Many(&'a [&'a str]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunBindingListRequest<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub work_items: RunBindingWorkItems<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunBindingSessionAddress<'a> {
    pub factory_project_id: &'a str,
    pub thread_id: &'a str,
    pub resource_id: &'a str,
    pub session_id: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunBindingSessionLookup {
    NotFound,
    Ambiguous { organization_count: usize },
    Found(Box<TerminalRunBindingRecord>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunBindingRevocation<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub work_item_id: &'a str,
    pub revoked_at_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalDecisionSupersession<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub work_item_id: &'a str,
    pub superseded_at_ms: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TerminalDecisionSupersessionResult {
    pub proposed_updated: u64,
    pub failed_updated: u64,
    pub stale_skipped: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecisionSupersessionOutcome {
    Updated,
    Stale,
}

const TERMINAL_BINDING_COLUMNS: &str = "id::text AS id, org_id, factory_project_id, work_item_id, \
    role, thread_id, resource_id, session_id, branch, status, \
    FLOOR(EXTRACT(EPOCH FROM created_at) * 1000)::bigint AS created_at_ms, \
    FLOOR(EXTRACT(EPOCH FROM revoked_at) * 1000)::bigint AS revoked_at_ms";

fn terminal_binding_from_row(row: &PgRow) -> Result<TerminalRunBindingRecord, sqlx::Error> {
    Ok(TerminalRunBindingRecord {
        id: row.try_get("id")?,
        org_id: row.try_get("org_id")?,
        factory_project_id: row.try_get("factory_project_id")?,
        work_item_id: row.try_get("work_item_id")?,
        role: row.try_get("role")?,
        thread_id: row.try_get("thread_id")?,
        resource_id: row.try_get("resource_id")?,
        session_id: row.try_get("session_id")?,
        branch: row.try_get("branch")?,
        status: row.try_get("status")?,
        created_at_ms: row.try_get("created_at_ms")?,
        revoked_at_ms: row.try_get("revoked_at_ms")?,
    })
}

pub async fn list_run_bindings(
    pool: &PgPool,
    request: RunBindingListRequest<'_>,
) -> Result<Vec<TerminalRunBindingRecord>, RunBindingError> {
    let work_items = match &request.work_items {
        RunBindingWorkItems::All | RunBindingWorkItems::One("") => None,
        RunBindingWorkItems::One(id) => Some(std::slice::from_ref(id)),
        RunBindingWorkItems::Many([]) => return Ok(Vec::new()),
        RunBindingWorkItems::Many(ids) => Some(*ids),
    };
    let rows = sqlx::query(&format!(
        "SELECT {TERMINAL_BINDING_COLUMNS} FROM factory_run_bindings \
         WHERE org_id = $1 AND factory_project_id = $2 \
           AND ($3::text[] IS NULL OR work_item_id = ANY($3)) \
         ORDER BY created_at ASC"
    ))
    .bind(request.org_id)
    .bind(request.factory_project_id)
    .bind(work_items)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(terminal_binding_from_row)
        .collect::<Result<Vec<_>, _>>()
        .map_err(RunBindingError::from)
}

pub async fn find_run_binding_by_session(
    pool: &PgPool,
    address: RunBindingSessionAddress<'_>,
) -> Result<RunBindingSessionLookup, RunBindingError> {
    let rows = sqlx::query(&format!(
        "SELECT {TERMINAL_BINDING_COLUMNS} FROM factory_run_bindings \
         WHERE factory_project_id = $1 AND thread_id = $2 AND resource_id = $3 AND session_id = $4 \
         ORDER BY (status = 'active') DESC, created_at DESC"
    ))
    .bind(address.factory_project_id)
    .bind(address.thread_id)
    .bind(address.resource_id)
    .bind(address.session_id)
    .fetch_all(pool)
    .await?;
    let Some(first) = rows.first() else {
        return Ok(RunBindingSessionLookup::NotFound);
    };
    let mut organizations = HashSet::new();
    for row in &rows {
        organizations.insert(row.try_get::<&str, _>("org_id")?);
    }
    if organizations.len() != 1 {
        return Ok(RunBindingSessionLookup::Ambiguous {
            organization_count: organizations.len(),
        });
    }
    Ok(RunBindingSessionLookup::Found(Box::new(
        terminal_binding_from_row(first)?,
    )))
}

pub async fn revoke_run_bindings_for_work_item(
    pool: &PgPool,
    request: RunBindingRevocation<'_>,
) -> Result<u64, RunBindingError> {
    let result = sqlx::query(
        "UPDATE factory_run_bindings SET status = 'revoked', \
         revoked_at = to_timestamp($4::float8 / 1000::float8) \
         WHERE org_id = $1 AND factory_project_id = $2 AND work_item_id = $3 AND status = 'active'",
    )
    .bind(request.org_id)
    .bind(request.factory_project_id)
    .bind(request.work_item_id)
    .bind(request.revoked_at_ms as f64)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

pub async fn supersede_terminal_decisions_for_work_item(
    pool: &PgPool,
    request: TerminalDecisionSupersession<'_>,
) -> Result<TerminalDecisionSupersessionResult, RunBindingError> {
    let rows = sqlx::query(
        r#"SELECT d.id::text AS id, COALESCE(r.status,d.status) AS status
         FROM factory_deferred_decisions d
         LEFT JOIN factory_gitlab_authoring_retries r ON r.decision_id=d.id
           AND r.org_id=d.org_id AND r.factory_project_id=d.factory_project_id
           AND r.evaluation_id=d.evaluation_id AND r.work_item_id=d.work_item_id
           AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision
         WHERE d.org_id=$1 AND d.factory_project_id=$2 AND d.work_item_id=$3
           AND COALESCE(r.status,d.status) IN ('proposed','failed')"#,
    )
    .bind(request.org_id)
    .bind(request.factory_project_id)
    .bind(request.work_item_id)
    .fetch_all(pool)
    .await?;
    let mut result = TerminalDecisionSupersessionResult::default();
    for row in &rows {
        let id: String = row.try_get("id")?;
        let observed_status: String = row.try_get("status")?;
        match supersede_terminal_decision(
            pool,
            &id,
            request.org_id,
            request.factory_project_id,
            &observed_status,
            request.superseded_at_ms,
        )
        .await?
        {
            DecisionSupersessionOutcome::Updated => match observed_status.as_str() {
                "proposed" => increment_count(&mut result.proposed_updated)?,
                "failed" => increment_count(&mut result.failed_updated)?,
                _ => return Err(RunBindingError::UnexpectedDecisionStatus(observed_status)),
            },
            DecisionSupersessionOutcome::Stale => increment_count(&mut result.stale_skipped)?,
        }
    }
    Ok(result)
}

async fn supersede_terminal_decision(
    pool: &PgPool,
    decision_id: &str,
    org_id: &str,
    factory_project_id: &str,
    observed_status: &str,
    superseded_at_ms: i64,
) -> Result<DecisionSupersessionOutcome, RunBindingError> {
    let mut transaction = pool.begin().await?;
    let current = sqlx::query(
        r#"SELECT COALESCE(r.status,d.status) AS status,
             COALESCE(r.failure_occurrence,d.failure_occurrence,0) AS failure_occurrence,
             r.decision_id IS NOT NULL AS sidecar
         FROM factory_deferred_decisions d
         LEFT JOIN factory_gitlab_authoring_retries r ON r.decision_id=d.id
           AND r.org_id=d.org_id AND r.factory_project_id=d.factory_project_id
           AND r.evaluation_id=d.evaluation_id AND r.work_item_id=d.work_item_id
           AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision
         WHERE d.id=$1::uuid AND d.org_id=$2 AND d.factory_project_id=$3
         FOR UPDATE OF d"#,
    )
    .bind(decision_id)
    .bind(org_id)
    .bind(factory_project_id)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(current) = current else {
        transaction.rollback().await?;
        return Ok(DecisionSupersessionOutcome::Stale);
    };
    let current_status: String = current.try_get("status")?;
    let sidecar: bool = current.try_get("sidecar")?;
    if current_status != observed_status {
        transaction.rollback().await?;
        return Ok(DecisionSupersessionOutcome::Stale);
    }
    let updated = if sidecar {
        match current_status.as_str() {
            "proposed" | "failed" => sqlx::query(
                r#"UPDATE factory_gitlab_authoring_retries r
                   SET status='superseded', lease_owner=NULL, lease_expires_at=NULL,
                       completed_at=to_timestamp($4::float8/1000),
                       updated_at=to_timestamp($4::float8/1000)
                   FROM factory_deferred_decisions d
                   WHERE r.decision_id=d.id AND r.org_id=d.org_id
                     AND r.factory_project_id=d.factory_project_id AND r.evaluation_id=d.evaluation_id
                     AND r.work_item_id=d.work_item_id AND r.idempotency_key=d.idempotency_key
                     AND r.decision=d.decision AND d.id=$1::uuid AND d.org_id=$2
                     AND d.factory_project_id=$3 AND d.status='succeeded' AND r.status=$5"#,
            )
            .bind(decision_id)
            .bind(org_id)
            .bind(factory_project_id)
            .bind(superseded_at_ms as f64)
            .bind(&current_status)
            .execute(&mut *transaction)
            .await?
            .rows_affected(),
            _ => {
                transaction.rollback().await?;
                return Ok(DecisionSupersessionOutcome::Stale);
            }
        }
    } else {
        match current_status.as_str() {
        "proposed" => {
            sqlx::query(
                "UPDATE factory_deferred_decisions \
                 SET status = 'superseded', updated_at = to_timestamp($4::float8 / 1000::float8), \
                     completed_at = to_timestamp($4::float8 / 1000::float8) \
                 WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3 AND status = 'proposed'",
            )
            .bind(decision_id)
            .bind(org_id)
            .bind(factory_project_id)
            .bind(superseded_at_ms as f64)
            .execute(&mut *transaction)
            .await?
            .rows_affected()
        }
        "failed" => {
            sqlx::query(
                "UPDATE factory_deferred_decisions \
                 SET status = 'superseded', updated_at = to_timestamp($4::float8 / 1000::float8) \
                 WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3 AND status = 'failed'",
            )
            .bind(decision_id)
            .bind(org_id)
            .bind(factory_project_id)
            .bind(superseded_at_ms as f64)
            .execute(&mut *transaction)
            .await?
            .rows_affected()
        }
        _ => {
            transaction.rollback().await?;
            return Ok(DecisionSupersessionOutcome::Stale);
        }
        }
    };
    if updated != 1 {
        transaction.rollback().await?;
        return Ok(DecisionSupersessionOutcome::Stale);
    }
    match current_status.as_str() {
        "proposed" => {
            sqlx::query(
                "DELETE FROM factory_attention_receipts \
                 WHERE org_id = $1 AND factory_project_id = $2 \
                   AND kind = 'automation-proposed' AND source_id = $3 AND occurrence = 0",
            )
            .bind(org_id)
            .bind(factory_project_id)
            .bind(decision_id)
            .execute(&mut *transaction)
            .await?;
        }
        "failed" => {
            let failure_occurrence: i32 = current.try_get("failure_occurrence")?;
            sqlx::query(
                "DELETE FROM factory_attention_receipts \
                 WHERE org_id = $1 AND factory_project_id = $2 \
                   AND kind = 'automation-failed' AND source_id = $3 AND occurrence = $4",
            )
            .bind(org_id)
            .bind(factory_project_id)
            .bind(decision_id)
            .bind(failure_occurrence)
            .execute(&mut *transaction)
            .await?;
        }
        _ => return Err(RunBindingError::UnexpectedDecisionStatus(current_status)),
    }
    transaction.commit().await?;
    Ok(DecisionSupersessionOutcome::Updated)
}

fn increment_count(count: &mut u64) -> Result<(), RunBindingError> {
    *count = count.checked_add(1).ok_or(RunBindingError::CountOverflow)?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardState {
    pub factory_project_id: String,
    pub stage_count: usize,
    pub terminal: bool,
}

pub trait RunBindingJudge {
    type CardError: std::fmt::Display;

    fn keep(&self, binding: &RunBinding) -> impl Future<Output = bool> + Send;

    fn card(
        &self,
        org_id: &str,
        work_item_id: &str,
    ) -> impl Future<Output = Result<Option<CardState>, Self::CardError>> + Send;
}

#[derive(Debug, thiserror::Error)]
pub enum RunBindingError {
    #[error("run binding query failed: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("terminal decision supersession count overflow")]
    CountOverflow,
    #[error("unexpected terminal decision status: {0}")]
    UnexpectedDecisionStatus(String),
}

pub(crate) const BINDING_COLUMNS: &str = "id::text AS id, org_id, factory_project_id, work_item_id, role, \
    thread_id, resource_id, session_id, branch, \
    FLOOR(EXTRACT(EPOCH FROM created_at) * 1000)::bigint AS created_at_ms";

pub(crate) fn binding_from_row(row: &sqlx::postgres::PgRow) -> Result<RunBinding, sqlx::Error> {
    Ok(RunBinding {
        id: row.try_get("id")?,
        org_id: row.try_get("org_id")?,
        factory_project_id: row.try_get("factory_project_id")?,
        work_item_id: row.try_get("work_item_id")?,
        role: row.try_get("role")?,
        thread_id: row.try_get("thread_id")?,
        resource_id: row.try_get("resource_id")?,
        session_id: row.try_get("session_id")?,
        branch: row.try_get("branch")?,
        created_at_ms: row.try_get("created_at_ms")?,
    })
}

pub async fn list_active_run_bindings(pool: &PgPool) -> Result<Vec<RunBinding>, RunBindingError> {
    let rows = sqlx::query(&format!(
        "SELECT {BINDING_COLUMNS} FROM factory_run_bindings WHERE status = 'active'"
    ))
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| binding_from_row(row).map_err(RunBindingError::from))
        .collect()
}

pub async fn revoke_run_binding(
    pool: &PgPool,
    binding: &RunBinding,
    revoked_at_ms: i64,
) -> Result<bool, RunBindingError> {
    let mut tx = pool.begin().await?;
    let current = sqlx::query(
        "SELECT status FROM factory_run_bindings
         WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
         FOR UPDATE",
    )
    .bind(&binding.id)
    .bind(&binding.org_id)
    .bind(&binding.factory_project_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(current) = current else {
        tx.rollback().await?;
        return Ok(false);
    };
    let status: String = current.try_get("status")?;
    if status != "active" {
        tx.rollback().await?;
        return Ok(false);
    }
    sqlx::query(
        "UPDATE factory_run_bindings
         SET status = 'revoked', revoked_at = to_timestamp($4::float8 / 1000::float8)
         WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3",
    )
    .bind(&binding.id)
    .bind(&binding.org_id)
    .bind(&binding.factory_project_id)
    .bind(revoked_at_ms as f64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn revoke_stale_run_bindings<J: RunBindingJudge>(
    pool: &PgPool,
    judge: &J,
    older_than_ms: i64,
    now_ms: i64,
    mut on_revoked: impl FnMut(&RunBinding),
) -> Result<usize, RunBindingError> {
    let bindings = list_active_run_bindings(pool).await?;
    let mut cards: HashMap<(String, String), Option<CardState>> = HashMap::new();
    let mut revoked = 0;
    for binding in &bindings {
        let mut stale = binding.created_at_ms < older_than_ms && !judge.keep(binding).await;
        if !stale {
            let key = (binding.org_id.clone(), binding.work_item_id.clone());
            let card = match cards.get(&key) {
                Some(card) => card.clone(),
                None => match judge.card(&binding.org_id, &binding.work_item_id).await {
                    Ok(card) => {
                        cards.insert(key, card.clone());
                        card
                    }
                    Err(error) => {
                        log::error!(
                            "stale-binding sweep could not read card {}: {error}",
                            binding.work_item_id
                        );
                        continue;
                    }
                },
            };
            stale = match card {
                None => true,
                Some(card) => {
                    card.stage_count != 1
                        || card.terminal
                        || card.factory_project_id != binding.factory_project_id
                }
            };
        }
        if stale && revoke_run_binding(pool, binding, now_ms).await? {
            revoked += 1;
            on_revoked(binding);
        }
    }
    Ok(revoked)
}
