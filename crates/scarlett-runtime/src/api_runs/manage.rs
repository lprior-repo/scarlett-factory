use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::status::from_flow;
use super::{ApiRunError, MAX_TITLE_BYTES, Run, Scope, check_identity, store};
use crate::flow::store::delete::{RemovalError, lock_run, remove_locked};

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

fn deletion_result(error: RemovalError) -> Result<Deletion, ApiRunError> {
    match error {
        RemovalError::Releasing => Ok(Deletion::Releasing),
        RemovalError::HasChildren => Err(ApiRunError::HasChildren),
        RemovalError::Active | RemovalError::Budget | RemovalError::Contended => {
            Err(ApiRunError::Active)
        }
        RemovalError::Database(error) => Err(error.into()),
    }
}

/// Deletes every row this scope owns for `run`, native and API metadata alike.
///
/// The lock order is `flow.run` -> `flow.step` -> `public.scarlett_api_runs`, shared with
/// `flow::store::delete::lock_run`. Because the run row is locked before anything is classified,
/// concurrent deletes serialize and the loser observes the committed absence. A deadlock retry
/// would only hide a violation of that order, so database errors are returned unchanged.
///
/// `flow.run` carries no organization, so the metadata row is what ties a run to a scope. That row
/// is locked and read before anything is deleted: a run whose metadata belongs to another
/// organization is reported absent rather than deleted, because removing the native row would
/// cascade into that organization's metadata. With no metadata row the native row is deletable by
/// any caller that can name its project, exactly as `flow::store::delete::remove_run` allows.
///
/// A native-only run and a metadata row orphaned by a missing native row are both reclaimed, so
/// `Deleted` never leaves metadata behind and `AlreadyAbsent` means neither row exists here. The
/// metadata delete comes first and alias/record rows follow through their cascading foreign keys;
/// if the native removal is refused the transaction rolls back and the metadata survives with it.
pub async fn delete(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
    force: bool,
) -> Result<Deletion, ApiRunError> {
    let mut tx = pool.begin().await?;
    let status = lock_run(&mut tx, scope.project(), run).await?;
    let owner: Option<(String, String)> = sqlx::query_as(
        "SELECT org, project_id FROM public.scarlett_api_runs WHERE run_id = $1 FOR UPDATE",
    )
    .bind(run)
    .fetch_optional(&mut *tx)
    .await?;
    if owner.as_ref().is_some_and(|(org, project)| {
        org != scope.org() || project != scope.project()
    }) {
        tx.rollback().await?;
        return Ok(Deletion::AlreadyAbsent);
    }
    if owner.is_some() {
        sqlx::query(
            "DELETE FROM public.scarlett_api_runs
             WHERE org = $1 AND project_id = $2 AND run_id = $3",
        )
        .bind(scope.org())
        .bind(scope.project())
        .bind(run)
        .execute(&mut *tx)
        .await?;
    }
    match status {
        None => {
            tx.commit().await?;
            Ok(if owner.is_some() {
                Deletion::Deleted
            } else {
                Deletion::AlreadyAbsent
            })
        }
        Some(status) => {
            if let Err(error) = remove_locked(&mut tx, scope.project(), run, &status, force).await {
                // Roll back explicitly: a refusal must leave the metadata row in place, and a
                // releasing run is still owned by its worker.
                tx.rollback().await?;
                return deletion_result(error);
            }
            tx.commit().await?;
            Ok(Deletion::Deleted)
        }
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
