//! Stale run-binding sweep of the Factory dispatcher against PostgreSQL. Ported from
//! `WorkItemsStorage.revokeStaleRunBindings`, `listActiveRunBindings` and `revokeRunBinding` in
//! `storage/domains/work-items/base.js`.
//!
//! The sweep's keep predicate and card reads are supplied by the caller through [`RunBindingJudge`]:
//! the original calls `#worksOpenCard` and the controller's session read, which belong to the
//! dispatcher, not this store. Card reads that fail skip the binding for this pass and are not cached.

use std::collections::HashMap;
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
