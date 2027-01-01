use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::{ApiRunError, MAX_ALIAS_BYTES, Scope, check_identity};

pub(crate) async fn attach_in(
    conn: &mut PgConnection,
    scope: &Scope,
    alias: &str,
    run: Uuid,
) -> Result<(), ApiRunError> {
    sqlx::query(
        "INSERT INTO public.scarlett_api_run_alias (org, project_id, alias, run_id)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(alias)
    .bind(run)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn resolve_optional(
    pool: &PgPool,
    scope: &Scope,
    alias: &str,
) -> Result<Option<Uuid>, ApiRunError> {
    resolve_optional_in(&mut *pool.acquire().await?, scope, alias).await
}

pub(crate) async fn resolve_in(
    conn: &mut PgConnection,
    scope: &Scope,
    alias: &str,
) -> Result<Uuid, ApiRunError> {
    resolve_optional_in(conn, scope, alias)
        .await?
        .ok_or(ApiRunError::NotFound)
}

async fn resolve_optional_in(
    conn: &mut PgConnection,
    scope: &Scope,
    alias: &str,
) -> Result<Option<Uuid>, ApiRunError> {
    check_identity(alias, MAX_ALIAS_BYTES, "alias")?;
    let run = sqlx::query_scalar(
        "SELECT a.run_id FROM public.scarlett_api_run_alias a
         JOIN public.scarlett_api_runs m
           ON m.org = a.org AND m.project_id = a.project_id AND m.run_id = a.run_id
         WHERE a.org = $1 AND a.project_id = $2 AND a.alias = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(alias)
    .fetch_optional(conn)
    .await?;
    Ok(run)
}

pub async fn resolve(pool: &PgPool, scope: &Scope, alias: &str) -> Result<Uuid, ApiRunError> {
    resolve_in(&mut *pool.acquire().await?, scope, alias).await
}
