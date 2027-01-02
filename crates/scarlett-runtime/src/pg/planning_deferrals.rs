use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use sqlx::{PgConnection, PgPool};

#[derive(Debug, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Deferral {
    pub work_item_id: String,
    pub deferred_by: String,
    pub deferred_at: DateTime<Utc>,
    pub reason: String,
    pub until_date: Option<NaiveDate>,
}

#[derive(Debug, thiserror::Error)]
pub enum DeferralError {
    #[error("Work item not found")]
    MissingItem,
    #[error("The work item has an active run")]
    ActiveRun,
    #[error("The work item is already deferred")]
    AlreadyDeferred,
    #[error("The work item is not deferred")]
    NotDeferred,
    #[error("The deferral date must be in the future")]
    InvalidDate,
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

pub async fn read_current(pool: &PgPool, org: &str, project: &str) -> Result<Vec<Deferral>, sqlx::Error> {
    sqlx::query_as("SELECT work_item_id, deferred_by, deferred_at, reason, until_date
        FROM factory_planning_deferrals WHERE org_id=$1 AND factory_project_id=$2
        AND ended_at IS NULL AND (until_date IS NULL OR until_date > (clock_timestamp() AT TIME ZONE 'UTC')::date)
        ORDER BY deferred_at DESC, work_item_id LIMIT 1000")
        .bind(org).bind(project).fetch_all(pool).await
}

pub async fn blocks_claim(connection: &mut PgConnection, org: &str, project: &str, item: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT factory_planning_blocks_claim($1,$2,$3)")
        .bind(org).bind(project).bind(item).fetch_one(connection).await
}

async fn lock_item(connection: &mut PgConnection, org: &str, project: &str, item: &str) -> Result<String, DeferralError> {
    let item: String = sqlx::query_scalar("SELECT factory_planning_item_id($1,$2,$3)")
        .bind(org).bind(project).bind(item).fetch_one(&mut *connection).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(factory_planning_item_lock($1,$2,$3))")
        .bind(org).bind(project).bind(&item).execute(&mut *connection).await?;
    let found: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM factory_board_items
        WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$3)")
        .bind(org).bind(project).bind(&item).fetch_one(&mut *connection).await?;
    if !found {
        return Err(DeferralError::MissingItem);
    }
    sqlx::query("SELECT factory_planning_expire($1,$2,$3)")
        .bind(org).bind(project).bind(&item).execute(&mut *connection).await?;
    Ok(item)
}

async fn has_active_run(connection: &mut PgConnection, org: &str, project: &str, item: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM factory_open_runs
        WHERE org_id=$1 AND factory_project_id=$2 AND ended_at IS NULL AND closed_at IS NULL
          AND factory_planning_item_id($1,$2,work_item_id)=$3
        UNION ALL SELECT 1 FROM factory_pending_starts p JOIN factory_run_bindings b ON b.id::text=p.binding_id
        WHERE p.org_id=$1 AND p.factory_project_id=$2 AND p.status='leased'
          AND p.lease_expires_at > clock_timestamp() AND factory_planning_item_id($1,$2,b.work_item_id)=$3
        UNION ALL SELECT 1 FROM factory_deferred_decisions
        WHERE org_id=$1 AND factory_project_id=$2 AND status='leased'
          AND lease_expires_at > clock_timestamp() AND decision->>'type'='invokeSkill'
          AND factory_planning_item_id($1,$2,work_item_id)=$3)")
        .bind(org).bind(project).bind(item).fetch_one(connection).await
}

pub async fn defer(connection: &mut PgConnection, org: &str, project: &str, item: &str, actor: &str, reason: &str, until_date: Option<NaiveDate>) -> Result<uuid::Uuid, DeferralError> {
    let item = lock_item(connection, org, project, item).await?;
    if until_date.is_some_and(|until| until <= Utc::now().date_naive()) {
        return Err(DeferralError::InvalidDate);
    }
    if has_active_run(connection, org, project, &item).await? {
        return Err(DeferralError::ActiveRun);
    }
    sqlx::query_scalar("INSERT INTO factory_planning_deferrals
        (org_id, factory_project_id, work_item_id, deferred_by, reason, until_date) VALUES ($1,$2,$3,$4,$5,$6)
        ON CONFLICT (org_id, factory_project_id, work_item_id) WHERE ended_at IS NULL DO NOTHING RETURNING id")
        .bind(org).bind(project).bind(item).bind(actor).bind(reason).bind(until_date)
        .fetch_optional(connection).await?.ok_or(DeferralError::AlreadyDeferred)
}

pub async fn resume(connection: &mut PgConnection, org: &str, project: &str, item: &str, actor: &str) -> Result<uuid::Uuid, DeferralError> {
    let item = lock_item(connection, org, project, item).await?;
    sqlx::query_scalar("UPDATE factory_planning_deferrals SET ended_at=clock_timestamp(), ended_by=$4, end_reason='resumed'
        WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND ended_at IS NULL RETURNING id")
        .bind(org).bind(project).bind(item).bind(actor).fetch_optional(connection).await?.ok_or(DeferralError::NotDeferred)
}
