use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::status::from_flow;
use super::{ApiRunError, MAX_TITLE_BYTES, Run, Scope, check_identity, store};
use crate::flow::store::delete::{Removal, RemovalError, remove_run};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Deletion {
    Deleted,
    AlreadyAbsent,
    Releasing,
}

struct Locked {
    title: String,
    parent: Option<Uuid>,
    archived_at: Option<DateTime<Utc>>,
    terminal: bool,
}

async fn lock(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    run: Uuid,
) -> Result<Locked, ApiRunError> {
    let row = sqlx::query(
        "SELECT m.title, m.parent_run, m.archived_at,
                CASE WHEN m.control_status <> '' THEN m.control_status ELSE f.status END AS status
         FROM public.scarlett_api_runs m
         LEFT JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
         WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3
         FOR UPDATE OF m",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ApiRunError::NotFound)?;
    let status = row.try_get::<Option<String>, _>("status")?;
    let terminal = match status.as_deref() {
        None | Some("") | Some("submitted") | Some("pending") | Some("runnable") => false,
        Some("paused") => false,
        Some("failed" | "dead" | "succeeded") => true,
        Some(status) => from_flow(status)?.is_terminal(),
    };
    Ok(Locked {
        title: row.try_get("title")?,
        parent: row.try_get("parent_run")?,
        archived_at: row.try_get("archived_at")?,
        terminal,
    })
}

async fn record(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    run: Uuid,
    kind: &str,
    body: Value,
) -> Result<(), ApiRunError> {
    sqlx::query(
        "INSERT INTO public.scarlett_api_run_records (org, project_id, run_id, seq, kind, body)
         SELECT $1, $2, $3, COALESCE(max(seq), 0) + 1, $4, $5
         FROM public.scarlett_api_run_records
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .bind(kind)
    .bind(body)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn lock_project(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
) -> Result<(), ApiRunError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!(
            "api-run-parent/{}:{}/{}:{}",
            scope.org().len(),
            scope.org(),
            scope.project().len(),
            scope.project()
        ))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn set_title(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
    title: &str,
) -> Result<Run, ApiRunError> {
    let title = title.trim();
    check_identity(title, MAX_TITLE_BYTES, "title")?;
    let mut tx = pool.begin().await?;
    let current = lock(&mut tx, scope, run).await?;
    if current.title != title {
        sqlx::query(
            "UPDATE public.scarlett_api_runs SET title = $4
             WHERE org = $1 AND project_id = $2 AND run_id = $3",
        )
        .bind(scope.org())
        .bind(scope.project())
        .bind(run)
        .bind(title)
        .execute(&mut *tx)
        .await?;
        let body = json!({"title": title, "previous_title": current.title});
        record(&mut tx, scope, run, "run.title", body).await?;
    }
    tx.commit().await?;
    store::get(pool, scope, run).await
}

async fn change_parent(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    run: Uuid,
    previous: Option<Uuid>,
    parent: Option<Uuid>,
) -> Result<(), ApiRunError> {
    sqlx::query(
        "UPDATE public.scarlett_api_runs SET parent_run = $4
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .bind(parent)
    .execute(&mut **tx)
    .await?;
    let body = json!({"parent_id": parent, "previous_parent_id": previous});
    record(tx, scope, run, "run.parent", body).await
}

pub async fn link_parent(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
    parent: Uuid,
) -> Result<Run, ApiRunError> {
    let mut tx = pool.begin().await?;
    lock_project(&mut tx, scope).await?;
    let current = lock(&mut tx, scope, run).await?;
    if parent == run {
        return Err(ApiRunError::Invalid("parent"));
    }
    lock(&mut tx, scope, parent).await?;
    let cycle: bool = sqlx::query_scalar(
        "WITH RECURSIVE ancestors(run_id, parent_run) AS (
             SELECT run_id, parent_run FROM public.scarlett_api_runs
             WHERE org = $1 AND project_id = $2 AND run_id = $3
             UNION
             SELECT m.run_id, m.parent_run FROM public.scarlett_api_runs m
             JOIN ancestors a ON m.run_id = a.parent_run
             WHERE m.org = $1 AND m.project_id = $2
         ) SELECT EXISTS (SELECT 1 FROM ancestors WHERE run_id = $4)",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(parent)
    .bind(run)
    .fetch_one(&mut *tx)
    .await?;
    if cycle {
        return Err(ApiRunError::Cycle);
    }
    if current.parent != Some(parent) {
        change_parent(&mut tx, scope, run, current.parent, Some(parent)).await?;
    }
    tx.commit().await?;
    store::get(pool, scope, run).await
}

pub async fn unlink_parent(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<Run, ApiRunError> {
    let mut tx = pool.begin().await?;
    lock_project(&mut tx, scope).await?;
    let current = lock(&mut tx, scope, run).await?;
    if current.parent.is_some() {
        change_parent(&mut tx, scope, run, current.parent, None).await?;
    }
    tx.commit().await?;
    store::get(pool, scope, run).await
}

pub async fn archive(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<Run, ApiRunError> {
    let mut tx = pool.begin().await?;
    let current = lock(&mut tx, scope, run).await?;
    if current.archived_at.is_none() {
        if !current.terminal {
            return Err(ApiRunError::Active);
        }
        sqlx::query(
            "UPDATE public.scarlett_api_runs SET archived_at = now()
             WHERE org = $1 AND project_id = $2 AND run_id = $3",
        )
        .bind(scope.org())
        .bind(scope.project())
        .bind(run)
        .execute(&mut *tx)
        .await?;
        record(&mut tx, scope, run, "run.archived", json!({})).await?;
    }
    tx.commit().await?;
    store::get(pool, scope, run).await
}

pub async fn unarchive(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<Run, ApiRunError> {
    let mut tx = pool.begin().await?;
    let current = lock(&mut tx, scope, run).await?;
    if current.archived_at.is_some() {
        sqlx::query(
            "UPDATE public.scarlett_api_runs SET archived_at = NULL
             WHERE org = $1 AND project_id = $2 AND run_id = $3",
        )
        .bind(scope.org())
        .bind(scope.project())
        .bind(run)
        .execute(&mut *tx)
        .await?;
        record(&mut tx, scope, run, "run.unarchived", json!({})).await?;
    } else if !current.terminal {
        return Err(ApiRunError::Active);
    }
    tx.commit().await?;
    store::get(pool, scope, run).await
}

pub async fn delete(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
    force: bool,
) -> Result<Deletion, ApiRunError> {
    let mut tx = pool.begin().await?;
    match lock(&mut tx, scope, run).await {
        Ok(_) => {}
        Err(ApiRunError::NotFound) => return Ok(Deletion::AlreadyAbsent),
        Err(other) => return Err(other),
    }
    tx.commit().await?;
    match remove_run(pool, scope.project(), run, force).await {
        Ok(Removal::Removed) => Ok(Deletion::Deleted),
        Ok(Removal::Absent) => {
            let deleted = sqlx::query(
                "DELETE FROM public.scarlett_api_runs
                 WHERE org = $1 AND project_id = $2 AND run_id = $3",
            )
            .bind(scope.org())
            .bind(scope.project())
            .bind(run)
            .execute(pool)
            .await?
            .rows_affected();
            Ok(if deleted == 0 {
                Deletion::AlreadyAbsent
            } else {
                Deletion::Deleted
            })
        }
        Err(RemovalError::HasChildren) => Err(ApiRunError::HasChildren),
        Err(RemovalError::Active) => Err(ApiRunError::Active),
        Err(RemovalError::Releasing) => Ok(Deletion::Releasing),
        Err(RemovalError::Budget) => Err(ApiRunError::Active),
        Err(RemovalError::Contended) => Err(ApiRunError::Active),
        Err(RemovalError::Database(error)) => Err(error.into()),
    }
}

pub async fn settings(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<Value, ApiRunError> {
    sqlx::query_scalar(
        "SELECT settings FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .fetch_optional(pool)
    .await?
    .ok_or(ApiRunError::NotFound)
}
