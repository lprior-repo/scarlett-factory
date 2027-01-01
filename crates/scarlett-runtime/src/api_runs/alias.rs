use sqlx::PgPool;
use uuid::Uuid;

use super::{ApiRunError, MAX_ALIAS_BYTES, Scope, check_identity};

pub(crate) async fn attach(
    pool: &PgPool,
    scope: &Scope,
    alias: &str,
    run: Uuid,
) -> Result<(), ApiRunError> {
    sqlx::query(
        "INSERT INTO public.scarlett_api_run_alias (org, project_id, alias, run_id)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (org, project_id, alias) DO NOTHING",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(alias)
    .bind(run)
    .execute(pool)
    .await?;
    let owner: Uuid = sqlx::query_scalar(
        "SELECT run_id FROM public.scarlett_api_run_alias
         WHERE org = $1 AND project_id = $2 AND alias = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(alias)
    .fetch_one(pool)
    .await?;
    if owner != run {
        return Err(ApiRunError::Conflict);
    }
    Ok(())
}

pub async fn resolve_optional(
    pool: &PgPool,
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
    .fetch_optional(pool)
    .await?;
    Ok(run)
}

pub async fn resolve(pool: &PgPool, scope: &Scope, alias: &str) -> Result<Uuid, ApiRunError> {
    resolve_optional(pool, scope, alias)
        .await?
        .ok_or(ApiRunError::NotFound)
}
