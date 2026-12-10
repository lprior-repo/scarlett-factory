//! Stale run-binding sweep of the Factory dispatcher against PostgreSQL. Ported from
//! `WorkItemsStorage.revokeStaleRunBindings`, `listActiveRunBindings` and `revokeRunBinding` in
//! `storage/domains/work-items/base.js`.
//!
//! The sweep's keep predicate and card reads are supplied by the caller through [`RunBindingJudge`]:
//! the original calls `#worksOpenCard` and the controller's session read, which belong to the
//! dispatcher, not this store. Card reads that fail skip the binding for this pass and are not cached.

use std::collections::{HashMap, HashSet};
use std::future::Future;

use sqlx::{PgPool, Row, postgres::PgRow};

/// An active or revoked run binding row, with timestamps as epoch milliseconds.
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
        "SELECT id::text AS id, status FROM factory_deferred_decisions \
         WHERE org_id = $1 AND factory_project_id = $2 AND work_item_id = $3 \
           AND status IN ('proposed', 'failed')",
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
        "SELECT status, COALESCE(failure_occurrence, 0) AS failure_occurrence \
         FROM factory_deferred_decisions \
         WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3 FOR UPDATE",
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
    if current_status != observed_status {
        transaction.rollback().await?;
        return Ok(DecisionSupersessionOutcome::Stale);
    }
    let updated = match current_status.as_str() {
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

/// The work item facts the sweep reads from a card: its project, stage count and terminal state.
/// `terminal` is the dispatcher's `#isTerminal`, computed by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardState {
    pub factory_project_id: String,
    pub stage_count: usize,
    pub terminal: bool,
}

/// Decisions the sweep delegates to the dispatcher.
pub trait RunBindingJudge {
    /// Error from reading a card. The sweep logs it and skips the binding for this pass.
    type CardError: std::fmt::Display;

    /// Consulted only for bindings older than the cutoff; `true` keeps the binding.
    fn keep(&self, binding: &RunBinding) -> impl Future<Output = bool> + Send;

    /// The card of a work item, `None` when it does not exist.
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

/// Decodes one row selected with [`BINDING_COLUMNS`].
pub(crate) fn binding_from_row(row: &PgRow) -> Result<RunBinding, sqlx::Error> {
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

/// `listActiveRunBindings`: every row with `status = 'active'`, in storage order.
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

/// `revokeRunBinding`: revokes one binding fenced on org, project and `status = 'active'`.
/// Returns `false` when the binding is no longer active or not in that org and project.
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

/// `revokeStaleRunBindings`. A binding is stale when it is older than `older_than_ms` and the judge
/// does not keep it, or when its card is missing, is not a single-stage open card of the binding's
/// project. Card reads are cached per work item for the pass, but only successful reads are cached.
/// Returns the number revoked; `on_revoked` runs for each.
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
