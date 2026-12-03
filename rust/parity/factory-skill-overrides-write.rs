//! Skill override mutations serialized on the project's revision row.

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres, Transaction};

#[derive(Clone, Copy)]
pub(super) struct Scope<'a> {
    pub(super) org: &'a str,
    pub(super) project: &'a str,
    pub(super) name: &'a str,
    pub(super) actor: &'a str,
}

pub(super) enum Write<'a> {
    Create,
    UpdateCreated,
    Edit { base_hash: &'a str },
}

const UPSERT: &str = "INSERT INTO factory_skill_overrides \
    (id, org_id, factory_project_id, skill_name, content, base_hash, kind, updated_by, updated_at) \
    VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, date_trunc('milliseconds', $8::timestamptz)) \
    ON CONFLICT (org_id, factory_project_id, skill_name) DO UPDATE SET \
      content = EXCLUDED.content, base_hash = EXCLUDED.base_hash, kind = EXCLUDED.kind, \
      updated_by = EXCLUDED.updated_by, updated_at = EXCLUDED.updated_at \
    WHERE EXCLUDED.kind = 'edit' OR factory_skill_overrides.kind <> 'created' \
    RETURNING updated_at::timestamptz";

const UPDATE_CREATED: &str = "UPDATE factory_skill_overrides SET content = $4, base_hash = '', \
    updated_by = $5, updated_at = date_trunc('milliseconds', $6::timestamptz) \
    WHERE org_id = $1 AND factory_project_id = $2 AND skill_name = $3 AND kind = 'created' \
    RETURNING updated_at::timestamptz";

pub(super) async fn is_created(pool: &PgPool, scope: Scope<'_>) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_skill_overrides \
         WHERE org_id = $1 AND factory_project_id = $2 AND skill_name = $3 AND kind = 'created')",
    )
    .bind(scope.org)
    .bind(scope.project)
    .bind(scope.name)
    .fetch_one(pool)
    .await
}

pub(super) async fn write(
    pool: &PgPool,
    scope: Scope<'_>,
    content: &str,
    command: Write<'_>,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    let mut tx = lock_revision(pool, scope).await?;
    let now = Utc::now();
    let updated = match command {
        Write::UpdateCreated => {
            sqlx::query_scalar(UPDATE_CREATED)
                .bind(scope.org)
                .bind(scope.project)
                .bind(scope.name)
                .bind(content)
                .bind(scope.actor)
                .bind(now)
                .fetch_optional(&mut *tx)
                .await?
        }
        Write::Create | Write::Edit { .. } => {
            let (kind, base_hash) = match command {
                Write::Edit { base_hash } => {
                    bump_revision(&mut tx, scope, now).await?;
                    ("edit", base_hash)
                }
                _ => ("created", ""),
            };
            sqlx::query_scalar(UPSERT)
                .bind(scope.org)
                .bind(scope.project)
                .bind(scope.name)
                .bind(content)
                .bind(base_hash)
                .bind(kind)
                .bind(scope.actor)
                .bind(now)
                .fetch_optional(&mut *tx)
                .await?
        }
    };
    if updated.is_some() && !matches!(command, Write::Edit { .. }) {
        bump_revision(&mut tx, scope, now).await?;
    }
    tx.commit().await?;
    Ok(updated)
}

pub(super) async fn delete(pool: &PgPool, scope: Scope<'_>) -> Result<bool, sqlx::Error> {
    let mut tx = lock_revision(pool, scope).await?;
    let deleted = sqlx::query(
        "DELETE FROM factory_skill_overrides \
         WHERE org_id = $1 AND factory_project_id = $2 AND skill_name = $3",
    )
    .bind(scope.org)
    .bind(scope.project)
    .bind(scope.name)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    if deleted {
        bump_revision(&mut tx, scope, Utc::now()).await?;
    }
    tx.commit().await?;
    Ok(deleted)
}

async fn lock_revision(
    pool: &PgPool,
    scope: Scope<'_>,
) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    // The original also ensures the revision row outside the mutation transaction.
    sqlx::query(
        "INSERT INTO factory_skill_override_revisions (id, org_id, factory_project_id, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, date_trunc('milliseconds', statement_timestamp())) \
         ON CONFLICT (org_id, factory_project_id) DO NOTHING",
    )
    .bind(scope.org)
    .bind(scope.project)
    .execute(pool)
    .await?;
    let mut tx = pool.begin().await?;
    sqlx::query_scalar::<_, i32>(
        "SELECT 1 FROM factory_skill_override_revisions \
         WHERE org_id = $1 AND factory_project_id = $2 FOR UPDATE",
    )
    .bind(scope.org)
    .bind(scope.project)
    .fetch_one(&mut *tx)
    .await?;
    Ok(tx)
}

async fn bump_revision(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope<'_>,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE factory_skill_override_revisions SET revision = revision + 1, \
         updated_at = date_trunc('milliseconds', $3::timestamptz) \
         WHERE org_id = $1 AND factory_project_id = $2",
    )
    .bind(scope.org)
    .bind(scope.project)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
