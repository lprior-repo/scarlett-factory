use std::future::Future;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::status::from_flow;
use super::{ApiRunError, MAX_TITLE_BYTES, Run, Scope, check_identity, store};
use crate::flow::store::delete::{Removal, RemovalError, is_deadlock, remove_in_tx};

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
        "SELECT m.title, m.parent_run, m.archived_at, f.status
         FROM public.scarlett_api_runs m
         JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
         WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3
         FOR UPDATE OF m",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ApiRunError::NotFound)?;
    let status = from_flow(&row.try_get::<String, _>("status")?)?;
    Ok(Locked {
        title: row.try_get("title")?,
        parent: row.try_get("parent_run")?,
        archived_at: row.try_get("archived_at")?,
        terminal: status.is_terminal(),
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

#[derive(Clone, Debug, PartialEq)]
pub struct ArchiveTransition {
    pub run: Run,
    pub changed: bool,
}

pub async fn archive(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
) -> Result<ArchiveTransition, ApiRunError> {
    let mut tx = pool.begin().await?;
    let current = lock(&mut tx, scope, run).await?;
    let changed = current.archived_at.is_none();
    if changed {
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
    let run = store::get_in(&mut *tx, scope, run).await?;
    tx.commit().await?;
    Ok(ArchiveTransition { run, changed })
}

pub async fn unarchive(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
) -> Result<ArchiveTransition, ApiRunError> {
    let mut tx = pool.begin().await?;
    let current = lock(&mut tx, scope, run).await?;
    let changed = current.archived_at.is_some();
    if changed {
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
    let run = store::get_in(&mut *tx, scope, run).await?;
    tx.commit().await?;
    Ok(ArchiveTransition { run, changed })
}

pub trait DeleteHook: Send + Sync {
    fn before_commit<'a>(
        &'a self,
        tx: &'a mut sqlx::Transaction<'_, sqlx::Postgres>,
        scope: &'a Scope,
        run: Uuid,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), ApiRunError>> + Send + 'a>>;
}

pub trait DeleteHook: Send + Sync {
    fn before_commit<'a>(
        &'a self,
        tx: &'a mut sqlx::Transaction<'_, sqlx::Postgres>,
        scope: &'a Scope,
        run: Uuid,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), ApiRunError>> + Send + 'a>>;
}

pub async fn delete(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
    force: bool,
) -> Result<Deletion, ApiRunError> {
    delete_with_hooks(pool, scope, run, force, &[]).await
}

pub async fn delete_with_hooks(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
    force: bool,
    hooks: &[&dyn DeleteHook],
) -> Result<Deletion, ApiRunError> {
    let mut attempt = 0;
    loop {
        let mut tx = pool.begin().await?;
        let status: Option<String> = sqlx::query_scalar(
            "SELECT status FROM flow.run WHERE project_id = $1 AND run_id = $2 FOR UPDATE",
        )
        .bind(scope.project())
        .bind(run)
        .fetch_optional(&mut *tx)
        .await?;
        if status.is_some() {
            sqlx::query("SELECT run_id FROM flow.step WHERE run_id = $1 FOR UPDATE")
                .bind(run)
                .fetch_all(&mut *tx)
                .await?;
        }
        let metadata: Option<Uuid> = sqlx::query_scalar(
            "SELECT run_id FROM public.scarlett_api_runs
             WHERE org = $1 AND project_id = $2 AND run_id = $3
             FOR UPDATE",
        )
        .bind(scope.org())
        .bind(scope.project())
        .bind(run)
        .fetch_optional(&mut *tx)
        .await?;
        if metadata.is_none() {
            let native_only = sqlx::query_scalar(
                "SELECT EXISTS (
                     SELECT 1 FROM flow.run f
                     WHERE f.project_id = $1 AND f.run_id = $2
                       AND NOT EXISTS (
                           SELECT 1 FROM public.scarlett_api_runs m
                           WHERE m.run_id = f.run_id
                       )
                 )",
            )
            .bind(scope.project())
            .bind(run)
            .fetch_one(&mut *tx)
            .await?;
            tx.rollback().await?;
            return if native_only {
                Err(ApiRunError::NotFound)
            } else {
                Ok(Deletion::AlreadyAbsent)
            };
        }
        if status.is_none() {
            tx.rollback().await?;
            return Ok(Deletion::AlreadyAbsent);
        }
        sqlx::query(
            "DELETE FROM public.scarlett_api_runs
             WHERE org = $1 AND project_id = $2 AND run_id = $3",
        )
        .bind(scope.org())
        .bind(scope.project())
        .bind(run)
        .execute(&mut *tx)
        .await?;
        let removal = match remove_in_tx(&mut tx, scope.project(), run, force).await {
            Ok(removal) => removal,
            Err(RemovalError::Database(error)) if is_deadlock(&error) && attempt < 3 => {
                attempt += 1;
                continue;
            }
            Err(RemovalError::Releasing) => {
                tx.rollback().await?;
                return Ok(Deletion::Releasing);
            }
            Err(RemovalError::HasChildren) => {
                tx.rollback().await?;
                return Err(ApiRunError::HasChildren);
            }
            Err(RemovalError::Active) => {
                tx.rollback().await?;
                return Err(ApiRunError::Active);
            }
            Err(RemovalError::Budget) => {
                tx.rollback().await?;
                return Err(ApiRunError::Budget);
            }
            Err(RemovalError::Contended) => {
                tx.rollback().await?;
                return Err(ApiRunError::Contended);
            }
            Err(RemovalError::Database(error)) => {
                tx.rollback().await?;
                return Err(error.into());
            }
        };
        if removal == Removal::Absent {
            tx.rollback().await?;
            return Ok(Deletion::AlreadyAbsent);
        }
        for hook in hooks {
            if let Err(error) = hook.before_commit(&mut tx, scope, run).await {
                tx.rollback().await?;
                return Err(error);
            }
        }
        tx.commit().await?;
        return Ok(Deletion::Deleted);
    }
}

pub async fn settings(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<Value, ApiRunError> {
    let settings = sqlx::query_scalar::<_, Value>(
        "SELECT settings FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .fetch_optional(pool)
    .await?
    .ok_or(ApiRunError::NotFound)?;
    Ok(settings)
}
