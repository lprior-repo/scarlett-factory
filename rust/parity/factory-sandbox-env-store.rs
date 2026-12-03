//! Scoped writes to the installed Factory sandbox-env and revision tables.

use axum::http::{HeaderMap, header};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, PgTransaction};

use super::{
    factory_js_text, factory_sandbox_env_input::AppliesTo, factory_sandbox_env_read::SandboxEnv,
};

pub(super) enum Command<'a> {
    Set {
        encrypted: &'a str,
        applies: AppliesTo,
    },
    Update(AppliesTo),
    Delete,
}

pub(super) enum Outcome {
    Saved(SandboxEnv),
    Deleted,
    MissingVariable,
    MissingProject,
}

/// The Factory route resolves the caller before constructing this write scope.
#[derive(Clone, Copy)]
pub(super) struct Scope<'a> {
    pub(super) org: &'a str,
    pub(super) actor: &'a str,
    pub(super) project: &'a str,
    pub(super) name: &'a str,
}

pub(super) async fn apply(
    pool: &PgPool,
    scope: Scope<'_>,
    command: Command<'_>,
    headers: &HeaderMap,
) -> Result<Outcome, sqlx::Error> {
    let mut tx = pool.begin().await?;
    // Serialize writes even when a name has no row to lock. Readers never see a
    // new revision without its variables; a canceled or failed transaction rolls back both.
    let project: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid FOR UPDATE",
    )
    .bind(scope.org)
    .bind(scope.project)
    .fetch_optional(&mut *tx)
    .await?;
    if project.is_none() {
        return Ok(Outcome::MissingProject);
    }
    let previous: Option<String> = sqlx::query_scalar(
        "SELECT applies_to FROM factory_sandbox_envs \
         WHERE org_id = $1 AND project_id = $2 AND name = $3 FOR UPDATE",
    )
    .bind(scope.org)
    .bind(scope.project)
    .bind(scope.name)
    .fetch_optional(&mut *tx)
    .await?;
    let built_before = matches!(previous.as_deref(), Some("build" | "both"));
    let (outcome, action, applies, revision) = match command {
        Command::Set { encrypted, applies } => (
            Outcome::Saved(set(&mut tx, scope, encrypted, applies).await?),
            "factory.sandbox_env.set",
            Some(applies),
            Some(built_before || applies.builds()),
        ),
        Command::Update(applies) => {
            let Some(previous) = previous else {
                return Ok(Outcome::MissingVariable);
            };
            (
                Outcome::Saved(update(&mut tx, scope, applies).await?),
                "factory.sandbox_env.updated",
                Some(applies),
                (previous != applies.wire()).then_some(built_before != applies.builds()),
            )
        }
        Command::Delete => {
            if previous.is_none() {
                return Ok(Outcome::MissingVariable);
            }
            sqlx::query("DELETE FROM factory_sandbox_envs WHERE org_id = $1 AND project_id = $2 AND name = $3")
                .bind(scope.org).bind(scope.project).bind(scope.name).execute(&mut *tx).await?;
            (
                Outcome::Deleted,
                "factory.sandbox_env.deleted",
                None,
                Some(built_before),
            )
        }
    };
    if let Some(build) = revision {
        bump(&mut tx, scope, build).await?;
    }
    tx.commit().await?;
    // The source awaits the durable audit attempt but never fails a saved mutation
    // on audit errors. Scarlett's configured local sandbox has no build callback.
    if audit(pool, scope, action, applies, headers).await.is_err() {
        eprintln!("Native sandbox environment audit failed for {action}");
    }
    Ok(outcome)
}

async fn set(
    tx: &mut PgTransaction<'_>,
    scope: Scope<'_>,
    encrypted: &str,
    applies: AppliesTo,
) -> Result<SandboxEnv, sqlx::Error> {
    sqlx::query_as(
        "INSERT INTO factory_sandbox_envs \
         (id, org_id, project_id, name, value, applies_to, created_by, updated_by, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $6, \
                 date_trunc('milliseconds', statement_timestamp()), date_trunc('milliseconds', statement_timestamp())) \
         ON CONFLICT (org_id, project_id, name) DO UPDATE SET value = EXCLUDED.value, \
              applies_to = EXCLUDED.applies_to, updated_by = EXCLUDED.updated_by, \
              updated_at = EXCLUDED.updated_at \
         RETURNING name, applies_to, updated_by, updated_at",
    ).bind(scope.org).bind(scope.project).bind(scope.name).bind(encrypted)
        .bind(applies.wire()).bind(scope.actor).fetch_one(&mut **tx).await
}

async fn update(
    tx: &mut PgTransaction<'_>,
    scope: Scope<'_>,
    applies: AppliesTo,
) -> Result<SandboxEnv, sqlx::Error> {
    sqlx::query_as(
        "UPDATE factory_sandbox_envs \
         SET applies_to = $4, updated_by = $5, updated_at = date_trunc('milliseconds', statement_timestamp()) \
         WHERE org_id = $1 AND project_id = $2 AND name = $3 \
         RETURNING name, applies_to, updated_by, updated_at",
    ).bind(scope.org).bind(scope.project).bind(scope.name).bind(applies.wire())
        .bind(scope.actor).fetch_one(&mut **tx).await
}

async fn bump(
    tx: &mut PgTransaction<'_>,
    scope: Scope<'_>,
    build: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_sandbox_env_revisions (id, org_id, project_id, revision, build_revision, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, gen_random_uuid()::text, \
                 CASE WHEN $3 THEN gen_random_uuid()::text ELSE '' END, date_trunc('milliseconds', statement_timestamp())) \
         ON CONFLICT (org_id, project_id) DO UPDATE SET revision = EXCLUDED.revision, \
         build_revision = CASE WHEN $3 THEN EXCLUDED.build_revision ELSE factory_sandbox_env_revisions.build_revision END, \
         updated_at = EXCLUDED.updated_at",
    ).bind(scope.org).bind(scope.project).bind(build).execute(&mut **tx).await?;
    Ok(())
}

async fn audit(
    pool: &PgPool,
    scope: Scope<'_>,
    action: &str,
    applies: Option<AppliesTo>,
    headers: &HeaderMap,
) -> Result<(), sqlx::Error> {
    let targets = json!([{ "type": "sandbox_env", "id": scope.name, "name": scope.name }]);
    let mut metadata = Map::new();
    if let Some(applies) = applies {
        metadata.insert("appliesTo".to_owned(), json!(applies.wire()));
    }
    metadata.insert("__actorProfile".to_owned(), json!({ "name": "Local user" }));
    let mut context = Map::new();
    if let Some(location) = headers
        .get("x-forwarded-for")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.split(',').next())
        .map(|h| h.trim_matches(factory_js_text::is_whitespace))
        .filter(|h| !h.is_empty())
    {
        context.insert("location".to_owned(), json!(location));
    }
    if let Some(user_agent) = headers
        .get(header::USER_AGENT)
        .and_then(|h| h.to_str().ok())
        .filter(|h| !h.is_empty())
    {
        context.insert("userAgent".to_owned(), json!(user_agent));
    }
    sqlx::query(
        "INSERT INTO audit_events \
            (id, org_id, actor_id, actor_type, action, targets, metadata, factory_project_id, context, occurred_at) \
         VALUES (gen_random_uuid(), $1, $2, 'human', $3, $4, $5, $6, $7, date_trunc('milliseconds', statement_timestamp()))",
    ).bind(scope.org).bind(scope.actor).bind(action).bind(targets).bind(Value::Object(metadata))
        .bind(scope.project).bind(Value::Object(context)).execute(pool).await?;
    Ok(())
}
