//! Native `prepareRunStart` of the Factory work-item store, ported from
//! `WorkItemsStorage.prepareRunStart` in `storage/domains/work-items/base.js` (lines 2715-2878).
//!
//! A run start replays a pending start for the same kickoff when its binding is still active, or
//! upserts the work item card, revokes the bindings the session and item held, binds the new run
//! and queues its kickoff. The card reads and writes go through [`CardStore`]: they carry the card
//! rules (session stamping, stage history, parent validation) that belong to the work-item store.
//! Everything else runs in one transaction on the store's connection.

use std::future::Future;

use serde_json::Value;
use sqlx::{PgConnection, PgPool, Row};

use crate::factory_dispatch_leases::{
    PENDING_START_COLUMNS, PendingStartRow, pending_start_from_row,
};
use crate::factory_run_bindings::{BINDING_COLUMNS, RunBinding, binding_from_row};

/// Transactions attempted before a unique violation is returned, as the original's retry loop.
const PREPARE_ATTEMPTS: u32 = 3;

/// The session a run start binds, as `WorkItemSessionInput`. `startedBy` is stamped by the card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkItemSession {
    pub session_id: String,
    pub branch: String,
    pub thread_id: String,
}

/// The card create fields of `CreateWorkItemInput` a run start may write, as sent. Optional
/// fields the original defaults with `??` stay `None` here and are defaulted by the store.
#[derive(Clone, Debug, PartialEq)]
pub struct NewWorkItem {
    pub board: Option<String>,
    pub external_source: Option<Value>,
    pub parent_work_item_id: Option<String>,
    pub title: String,
    pub description: Option<String>,
    pub stages: Option<Vec<String>>,
    pub metadata: Option<Value>,
}

/// Arguments of `prepareRunStart`. An empty `work_item_id`, `expected_binding_id` or parent id is
/// falsy in the original and is treated as absent.
pub struct RunStartInput<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub user_id: &'a str,
    pub role: &'a str,
    pub session: &'a WorkItemSession,
    pub resource_id: &'a str,
    pub kickoff_key: &'a str,
    pub kickoff_message: Option<&'a str>,
    pub expected_binding_id: Option<&'a str>,
    pub work_item_id: Option<&'a str>,
    pub work_item: &'a NewWorkItem,
    pub now_ms: i64,
}

/// The run's identity and clock, passed to every card call.
pub struct RunStartContext<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub user_id: &'a str,
    pub role: &'a str,
    pub session: &'a WorkItemSession,
    pub now_ms: i64,
}

/// The work-item card operations `prepareRunStart` delegates to the work-item store. Each runs on
/// the transaction's connection, so a run start stays atomic.
pub trait CardStore: Sync {
    type Card: Send;
    type Error: std::fmt::Debug + std::fmt::Display + Send;

    /// The card's id.
    fn card_id(card: &Self::Card) -> &str;

    /// Whether `error` is a unique-key violation, which the run start retries.
    fn is_unique_violation(error: &Self::Error) -> bool;

    /// `findOne` on `id`, scoped to the org and project (base.js 2740 replay, 2759).
    fn find_by_id(
        &self,
        conn: &mut PgConnection,
        ctx: &RunStartContext<'_>,
        id: &str,
    ) -> impl Future<Output = Result<Option<Self::Card>, Self::Error>> + Send;

    /// `findOne` on `source_key`, scoped to the org and project (base.js 2763).
    fn find_by_source_key(
        &self,
        conn: &mut PgConnection,
        ctx: &RunStartContext<'_>,
        source_key: &str,
    ) -> impl Future<Output = Result<Option<Self::Card>, Self::Error>> + Send;

    /// `updateAtomic` of an existing card: stamps the role's session and bumps its revision (base.js 2770).
    fn update_sessions(
        &self,
        conn: &mut PgConnection,
        ctx: &RunStartContext<'_>,
        card_id: &str,
    ) -> impl Future<Output = Result<Self::Card, Self::Error>> + Send;

    /// `#copyLegacyParent`: copies a parent that exists only in the legacy store (base.js 2780).
    fn ensure_legacy_parent(
        &self,
        conn: &mut PgConnection,
        ctx: &RunStartContext<'_>,
        parent_id: &str,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// `validateParentRelation` over `findMany` of the project's cards, for a new card with this parent (base.js 2781).
    fn validate_parent(
        &self,
        conn: &mut PgConnection,
        ctx: &RunStartContext<'_>,
        parent_id: &str,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// `insertOne` of a new card: stage history, stamped sessions and revision 1 (base.js 2785).
    fn insert(
        &self,
        conn: &mut PgConnection,
        ctx: &RunStartContext<'_>,
        item: &NewWorkItem,
        source_key: Option<&str>,
    ) -> impl Future<Output = Result<Self::Card, Self::Error>> + Send;
}

/// The result of `prepareRunStart`.
#[derive(Debug)]
pub struct PreparedRunStart<C> {
    pub card: C,
    pub binding: RunBinding,
    pub pending_start: PendingStartRow,
    pub replayed: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum PrepareRunStartError<E: std::fmt::Debug + std::fmt::Display> {
    #[error("run binding superseded")]
    Superseded,
    #[error("run start query failed: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("work item store failed: {0}")]
    Store(E),
}

/// `prepareRunStart`: replays or creates the run start for one kickoff in one transaction,
/// retrying up to three times on a unique violation.
pub async fn prepare_run_start<S: CardStore>(
    pool: &PgPool,
    store: &S,
    input: &RunStartInput<'_>,
) -> Result<PreparedRunStart<S::Card>, PrepareRunStartError<S::Error>> {
    let mut attempt = 1;
    loop {
        match prepare_once(pool, store, input).await {
            Err(error) if attempt < PREPARE_ATTEMPTS && is_unique_violation::<S>(&error) => {
                attempt += 1;
            }
            result => return result,
        }
    }
}

async fn prepare_once<S: CardStore>(
    pool: &PgPool,
    store: &S,
    input: &RunStartInput<'_>,
) -> Result<PreparedRunStart<S::Card>, PrepareRunStartError<S::Error>> {
    let mut tx = pool.begin().await?;
    let prepared = prepare_in_tx(store, &mut tx, input).await?;
    tx.commit().await?;
    Ok(prepared)
}

fn is_unique_violation<S: CardStore>(error: &PrepareRunStartError<S::Error>) -> bool {
    match error {
        PrepareRunStartError::Sql(error) => error
            .as_database_error()
            .is_some_and(|error| error.code().as_deref() == Some("23505")),
        PrepareRunStartError::Store(error) => S::is_unique_violation(error),
        PrepareRunStartError::Superseded => false,
    }
}

async fn prepare_in_tx<S: CardStore>(
    store: &S,
    conn: &mut PgConnection,
    input: &RunStartInput<'_>,
) -> Result<PreparedRunStart<S::Card>, PrepareRunStartError<S::Error>> {
    let ctx = RunStartContext {
        org_id: input.org_id,
        factory_project_id: input.factory_project_id,
        user_id: input.user_id,
        role: input.role,
        session: input.session,
        now_ms: input.now_ms,
    };
    let work_item_id = non_empty(input.work_item_id);

    if let Some(expected) = non_empty(input.expected_binding_id) {
        let Some(item_id) = work_item_id else {
            return Err(PrepareRunStartError::Superseded);
        };
        let active = sqlx::query(
            "SELECT 1 FROM factory_run_bindings
             WHERE id::text = $1 AND org_id = $2 AND factory_project_id = $3
               AND work_item_id = $4 AND role = $5 AND status = 'active'",
        )
        .bind(expected)
        .bind(ctx.org_id)
        .bind(ctx.factory_project_id)
        .bind(item_id)
        .bind(ctx.role)
        .fetch_optional(&mut *conn)
        .await?;
        if active.is_none() {
            return Err(PrepareRunStartError::Superseded);
        }
    }

    let prior = sqlx::query(&format!(
        "SELECT {PENDING_START_COLUMNS} FROM factory_pending_starts
         WHERE org_id = $1 AND factory_project_id = $2 AND kickoff_key = $3
         LIMIT 1"
    ))
    .bind(ctx.org_id)
    .bind(ctx.factory_project_id)
    .bind(input.kickoff_key)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(prior) = prior {
        let prior = pending_start_from_row(&prior)?;
        if let Some((card, binding)) = replayable(store, &mut *conn, &ctx, &prior).await? {
            return Ok(PreparedRunStart {
                card,
                binding,
                pending_start: prior,
                replayed: true,
            });
        }
        sqlx::query(
            "DELETE FROM factory_pending_starts
             WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3",
        )
        .bind(&prior.id)
        .bind(ctx.org_id)
        .bind(ctx.factory_project_id)
        .execute(&mut *conn)
        .await?;
    }

    let source_key = external_source_key(input.work_item.external_source.as_ref());
    let found = match (work_item_id, source_key.as_deref()) {
        (Some(id), _) => store.find_by_id(&mut *conn, &ctx, id).await,
        (None, Some(key)) => store.find_by_source_key(&mut *conn, &ctx, key).await,
        (None, None) => Ok(None),
    };
    let card = match found.map_err(PrepareRunStartError::Store)? {
        Some(card) => {
            let id = S::card_id(&card).to_owned();
            store
                .update_sessions(&mut *conn, &ctx, &id)
                .await
                .map_err(PrepareRunStartError::Store)?
        }
        None => {
            if let Some(parent) = non_empty(input.work_item.parent_work_item_id.as_deref()) {
                store
                    .ensure_legacy_parent(&mut *conn, &ctx, parent)
                    .await
                    .map_err(PrepareRunStartError::Store)?;
                store
                    .validate_parent(&mut *conn, &ctx, parent)
                    .await
                    .map_err(PrepareRunStartError::Store)?;
            }
            store
                .insert(&mut *conn, &ctx, input.work_item, source_key.as_deref())
                .await
                .map_err(PrepareRunStartError::Store)?
        }
    };
    let item_id = S::card_id(&card).to_owned();

    let now = ctx.now_ms as f64;
    sqlx::query(
        "UPDATE factory_run_bindings
         SET status = 'revoked', revoked_at = to_timestamp($5::float8 / 1000::float8)
         WHERE org_id = $1 AND factory_project_id = $2 AND thread_id = $3
           AND resource_id = $4 AND session_id = $6 AND status = 'active'",
    )
    .bind(ctx.org_id)
    .bind(ctx.factory_project_id)
    .bind(&ctx.session.thread_id)
    .bind(input.resource_id)
    .bind(now)
    .bind(&ctx.session.session_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE factory_run_bindings
         SET status = 'revoked', revoked_at = to_timestamp($5::float8 / 1000::float8)
         WHERE org_id = $1 AND factory_project_id = $2 AND work_item_id = $3
           AND role = $4 AND status = 'active'",
    )
    .bind(ctx.org_id)
    .bind(ctx.factory_project_id)
    .bind(&item_id)
    .bind(ctx.role)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE factory_run_bindings
         SET status = 'revoked', revoked_at = to_timestamp($5::float8 / 1000::float8)
         WHERE org_id = $1 AND factory_project_id = $2 AND work_item_id = $3
           AND session_id = $4 AND status = 'active'",
    )
    .bind(ctx.org_id)
    .bind(ctx.factory_project_id)
    .bind(&item_id)
    .bind(&ctx.session.session_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;

    let binding_row = sqlx::query(&format!(
        "INSERT INTO factory_run_bindings
            (id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id,
             session_id, branch, status, created_at, revoked_at)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, $8, 'active',
                 to_timestamp($9::float8 / 1000::float8), NULL)
         RETURNING {BINDING_COLUMNS}"
    ))
    .bind(ctx.org_id)
    .bind(ctx.factory_project_id)
    .bind(&item_id)
    .bind(ctx.role)
    .bind(&ctx.session.thread_id)
    .bind(input.resource_id)
    .bind(&ctx.session.session_id)
    .bind(&ctx.session.branch)
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;
    let binding = binding_from_row(&binding_row)?;

    let pending_row = sqlx::query(&format!(
        "INSERT INTO factory_pending_starts
            (id, org_id, factory_project_id, binding_id, kickoff_key, message, status, attempts,
             available_at, lease_owner, lease_expires_at, created_at, updated_at)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, 'pending', 0,
                 to_timestamp($6::float8 / 1000::float8), NULL, NULL,
                 to_timestamp($6::float8 / 1000::float8), to_timestamp($6::float8 / 1000::float8))
         RETURNING {PENDING_START_COLUMNS}"
    ))
    .bind(ctx.org_id)
    .bind(ctx.factory_project_id)
    .bind(&binding.id)
    .bind(input.kickoff_key)
    .bind(input.kickoff_message)
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;
    let pending_start = pending_start_from_row(&pending_row)?;

    Ok(PreparedRunStart {
        card,
        binding,
        pending_start,
        replayed: false,
    })
}

/// The replay check of a prior pending start: its binding must still be active and its card must
/// exist. A card read runs whenever the binding exists, as in the original.
async fn replayable<S: CardStore>(
    store: &S,
    conn: &mut PgConnection,
    ctx: &RunStartContext<'_>,
    prior: &PendingStartRow,
) -> Result<Option<(S::Card, RunBinding)>, PrepareRunStartError<S::Error>> {
    let Some(row) = sqlx::query(&format!(
        "SELECT {BINDING_COLUMNS}, status FROM factory_run_bindings
         WHERE id::text = $1 AND org_id = $2 AND factory_project_id = $3"
    ))
    .bind(&prior.binding_id)
    .bind(ctx.org_id)
    .bind(ctx.factory_project_id)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let status: String = row.try_get("status")?;
    let binding = binding_from_row(&row)?;
    let card = store
        .find_by_id(&mut *conn, ctx, &binding.work_item_id)
        .await
        .map_err(PrepareRunStartError::Store)?;
    Ok(card
        .filter(|_| status == "active")
        .map(|card| (card, binding)))
}

/// `externalSourceKey`: the key a card of this external source is found by, `None` when there is
/// no source. Identifiers are strings in the contract, so non-string values are not JS-exact.
pub fn external_source_key(source: Option<&Value>) -> Option<String> {
    let source = source.filter(|value| js_truthy(value))?;
    let field = |name: &str| {
        source
            .get(name)
            .map_or_else(|| "undefined".to_owned(), js_text)
    };
    let workspace = match source.get("workspaceId").filter(|value| js_truthy(value)) {
        Some(value) => format!("{}:", js_text(value)),
        None => String::new(),
    };
    Some(format!(
        "{}:{}:{}{}",
        field("integrationId"),
        field("type"),
        workspace,
        field("externalId")
    ))
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn js_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Array(_) | Value::Object(_) => value.to_string(),
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}
