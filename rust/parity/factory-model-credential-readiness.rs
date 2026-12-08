//! PostgreSQL readiness for the installed Factory model-credentials domain.
//!
//! Call `ensure_ready` before listing credentials. Readiness errors are
//! intentionally independent from catalog reads: the HTTP layer may treat
//! initialization as best-effort, but a subsequent list query still returns its
//! real database/decryption failure rather than an empty credential catalog.

use std::sync::atomic::{AtomicBool, Ordering};

use sqlx::PgPool;
use thiserror::Error;

use super::{
    factory_model_credential_reads::{self, CredentialCatalog, CredentialReadError},
    factory_sandbox_env_input::{SecretKey, factory_secret_read::ReadError},
};

pub(super) const MODEL_CREDENTIALS_TABLE: &str = "model_provider_credentials";
pub(super) const OAUTH_SESSIONS_TABLE: &str = "oauth_login_sessions";

#[derive(Debug, Error)]
pub(super) enum ReadinessError {
    #[error("model credential storage initialization failed: {0}")]
    Database(#[from] sqlx::Error),
    #[error("model credential migration failed: {0}")]
    Migration(#[from] CredentialReadError),
}
const INIT_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);

/// Per-storage handle retry gate matching the Factory provider-credentials
/// route: failures are suppressed for 15 seconds; success is not cached.
#[derive(Default)]
pub(super) struct ReadinessGate {
    failed_at: tokio::sync::Mutex<Option<tokio::time::Instant>>,
    /// The last failure was a stored secret that this instance's key cannot read
    /// (`secretKeyMismatchHint` in the installed secret-encryption module).
    secret_key_mismatch: AtomicBool,
}

impl ReadinessGate {
    /// `Ok(false)` means readiness is still in the retry window. Keep the
    /// subsequent list operation separate so real list failures still escape.
    pub(super) async fn ensure_ready_soft(
        &self,
        pool: &PgPool,
        key: &SecretKey,
    ) -> Result<bool, ReadinessError> {
        let now = tokio::time::Instant::now();
        if self
            .failed_at
            .lock()
            .await
            .is_some_and(|failed_at| now.duration_since(failed_at) < INIT_RETRY_INTERVAL)
        {
            return Ok(false);
        }
        match ensure_ready(pool, key).await {
            Ok(()) => {
                *self.failed_at.lock().await = None;
                self.secret_key_mismatch.store(false, Ordering::Relaxed);
                Ok(true)
            }
            Err(error) => {
                *self.failed_at.lock().await = Some(tokio::time::Instant::now());
                self.secret_key_mismatch.store(
                    matches!(
                        error,
                        ReadinessError::Migration(CredentialReadError::Decryption(
                            ReadError::WrongKey | ReadError::UnknownKeyId(_),
                        ))
                    ),
                    Ordering::Relaxed,
                );
                Err(error)
            }
        }
    }

    pub(super) fn secret_key_mismatch(&self) -> bool {
        self.secret_key_mismatch.load(Ordering::Relaxed)
    }
}

/// Ensure both shipped collections and migrate every legacy credential value.
/// Failed calls are not cached; each later request retries initialization.
pub(super) async fn ensure_ready(pool: &PgPool, key: &SecretKey) -> Result<(), ReadinessError> {
    let mut transaction = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('factory:model-credentials:schema'))")
        .execute(&mut *transaction)
        .await?;
    ensure_schemas(&mut transaction).await?;
    transaction.commit().await?;
    factory_model_credential_reads::migrate_credentials(pool, key).await?;
    Ok(())
}

/// Read catalog grants only after the caller's readiness policy has run.
/// Storage/decryption failures here are actual list failures, not readiness
/// failures that can safely be converted to an empty result.
pub(super) async fn list_initialized(
    pool: &PgPool,
    org: &str,
    user: &str,
    key: &SecretKey,
) -> Result<CredentialCatalog, CredentialReadError> {
    factory_model_credential_reads::list_initialized_credentials(pool, org, user, key).await
}

async fn ensure_schemas(
    connection: &mut sqlx::Transaction<'_, sqlx::Postgres>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS model_provider_credentials (
            id UUID PRIMARY KEY,
            org_id TEXT NOT NULL,
            user_id TEXT NULL,
            provider TEXT NOT NULL,
            type TEXT NOT NULL,
            data JSONB NOT NULL,
            created_at TIMESTAMPTZ NOT NULL,
            updated_at TIMESTAMPTZ NOT NULL,
            refresh_failed_at TIMESTAMPTZ NULL
        )",
    )
    .execute(&mut **connection)
    .await?;
    evolve_columns(
        connection,
        MODEL_CREDENTIALS_TABLE,
        &[
            ("id", "UUID PRIMARY KEY"),
            ("org_id", "TEXT NOT NULL"),
            ("user_id", "TEXT"),
            ("provider", "TEXT NOT NULL"),
            ("type", "TEXT NOT NULL"),
            ("data", "JSONB NOT NULL"),
            ("created_at", "TIMESTAMPTZ NOT NULL"),
            ("updated_at", "TIMESTAMPTZ NOT NULL"),
            ("refresh_failed_at", "TIMESTAMPTZ"),
        ],
    )
    .await?;
    sqlx::query("ALTER TABLE model_provider_credentials ALTER COLUMN user_id DROP NOT NULL")
        .execute(&mut **connection)
        .await?;
    sqlx::query(
        "CREATE UNIQUE INDEX IF NOT EXISTS model_provider_credentials_user_unique
         ON model_provider_credentials (org_id, user_id, provider) WHERE user_id IS NOT NULL",
    )
    .execute(&mut **connection)
    .await?;
    sqlx::query(
        "CREATE UNIQUE INDEX IF NOT EXISTS model_provider_credentials_org_unique
         ON model_provider_credentials (org_id, provider) WHERE user_id IS NULL",
    )
    .execute(&mut **connection)
    .await?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS oauth_login_sessions (
            session_id TEXT PRIMARY KEY,
            org_id TEXT NOT NULL,
            user_id TEXT NOT NULL,
            provider TEXT NOT NULL,
            kind TEXT NOT NULL,
            credential_scope TEXT NULL,
            pending JSONB NOT NULL,
            expires_at TIMESTAMPTZ NOT NULL,
            next_poll_at TIMESTAMPTZ NULL,
            created_at TIMESTAMPTZ NOT NULL
        )",
    )
    .execute(&mut **connection)
    .await?;
    evolve_columns(
        connection,
        OAUTH_SESSIONS_TABLE,
        &[
            ("session_id", "TEXT PRIMARY KEY"),
            ("org_id", "TEXT NOT NULL"),
            ("user_id", "TEXT NOT NULL"),
            ("provider", "TEXT NOT NULL"),
            ("kind", "TEXT NOT NULL"),
            ("credential_scope", "TEXT"),
            ("pending", "JSONB NOT NULL"),
            ("expires_at", "TIMESTAMPTZ NOT NULL"),
            ("next_poll_at", "TIMESTAMPTZ"),
            ("created_at", "TIMESTAMPTZ NOT NULL"),
        ],
    )
    .await?;
    sqlx::query("ALTER TABLE oauth_login_sessions ALTER COLUMN credential_scope DROP NOT NULL")
        .execute(&mut **connection)
        .await?;
    Ok(())
}

async fn evolve_columns(
    connection: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    table: &str,
    columns: &[(&str, &str)],
) -> Result<(), sqlx::Error> {
    for (name, ddl) in columns {
        let query = format!("ALTER TABLE {table} ADD COLUMN IF NOT EXISTS {name} {ddl}");
        sqlx::query(&query).execute(&mut **connection).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::factory_model_projection::{AccessLevel, AccessName};
    use super::*;
    use serde_json::Value;
    use sqlx::{postgres::PgPoolOptions, types::Json};

    const DATABASE: &str = "postgres://factory:factory@127.0.0.1:54339/scarlett_credential_reads";

    #[tokio::test]
    #[ignore = "requires the isolated credential PostgreSQL oracle"]
    async fn initializes_cold_and_evolved_schemas_and_retries() {
        assert_eq!(
            std::env::var("SCARLETT_CREDENTIAL_READ_DB").as_deref(),
            Ok(DATABASE)
        );
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect(DATABASE)
            .await
            .expect("connect to isolated PostgreSQL");
        let key = SecretKey::from_config("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=")
            .expect("synthetic key");
        sqlx::query(
            "DROP TABLE IF EXISTS oauth_login_sessions, model_provider_credentials CASCADE",
        )
        .execute(&pool)
        .await
        .expect("reset cold-schema case");
        let gate = ReadinessGate::default();
        assert!(
            gate.ensure_ready_soft(&pool, &key)
                .await
                .expect("create cold schemas")
        );
        assert!(
            gate.ensure_ready_soft(&pool, &key)
                .await
                .expect("successful readiness is not cached")
        );

        sqlx::query("DROP TABLE oauth_login_sessions, model_provider_credentials CASCADE")
            .execute(&pool)
            .await
            .expect("reset evolved-schema case");
        sqlx::query(
            "CREATE TABLE model_provider_credentials (
                id UUID PRIMARY KEY, org_id TEXT, user_id TEXT, provider TEXT, type TEXT,
                data JSONB, created_at TIMESTAMPTZ, updated_at TIMESTAMPTZ
            )",
        )
        .execute(&pool)
        .await
        .expect("create evolved credentials table");
        sqlx::query(
            "CREATE TABLE oauth_login_sessions (
                session_id TEXT PRIMARY KEY, org_id TEXT, user_id TEXT, provider TEXT,
                kind TEXT, pending JSONB, expires_at TIMESTAMPTZ, created_at TIMESTAMPTZ
            )",
        )
        .execute(&pool)
        .await
        .expect("create evolved oauth table");
        for id in [
            "00000000-0000-0000-0000-000000000001",
            "00000000-0000-0000-0000-000000000002",
        ] {
            sqlx::query(
                "INSERT INTO model_provider_credentials
                    (id, org_id, user_id, provider, type, data, created_at, updated_at)
                 VALUES ($1::uuid, 'org', 'user', 'duplicate', 'api_key', $2, NOW(), NOW())",
            )
            .bind(id)
            .bind(Json(Value::String(
                r#"{"type":"api_key","key":"x"}"#.to_owned(),
            )))
            .execute(&pool)
            .await
            .expect("seed duplicate legacy owner rows");
        }
        assert!(
            ensure_ready(&pool, &key).await.is_err(),
            "duplicate owner keys fail unique-index creation"
        );
        sqlx::query(
            "DELETE FROM model_provider_credentials
             WHERE id = '00000000-0000-0000-0000-000000000002'",
        )
        .execute(&pool)
        .await
        .expect("remove duplicate before retry");
        ensure_ready(&pool, &key).await.expect("retry after repair");
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (
                    SELECT 1 FROM information_schema.columns
                    WHERE table_schema = current_schema()
                      AND table_name = 'oauth_login_sessions'
                      AND column_name = 'credential_scope'
                )",
            )
            .fetch_one(&pool)
            .await
            .expect("read evolved column"),
            "missing OAuth credential_scope"
        );
        for (id, user_id, provider, kind, credential) in [
            (
                "00000000-0000-0000-0000-000000000003",
                None,
                "oauth",
                "oauth",
                r#"{"type":"oauth"}"#,
            ),
            (
                "00000000-0000-0000-0000-000000000004",
                None,
                "shadow",
                "oauth",
                r#"{"type":"oauth"}"#,
            ),
            (
                "00000000-0000-0000-0000-000000000005",
                Some("user"),
                "shadow",
                "api_key",
                r#"{"type":"api_key","key":"  "}"#,
            ),
        ] {
            sqlx::query(
                "INSERT INTO model_provider_credentials
                    (id, org_id, user_id, provider, type, data, created_at, updated_at, refresh_failed_at)
                 VALUES ($1::uuid, 'org', $2, $3, $4, $5, NOW(), NOW(), NOW())",
            )
            .bind(id)
            .bind(user_id)
            .bind(provider)
            .bind(kind)
            .bind(Json(Value::String(credential.to_owned())))
            .execute(&pool)
            .await
            .expect("seed synthetic scope and refresh cases");
        }
        let catalog = list_initialized(&pool, "org", "user", &key)
            .await
            .expect("read tenant credentials");
        assert_eq!(
            catalog.access_for("oauth"),
            AccessLevel::Level(AccessName::Oauth)
        );
        assert_eq!(catalog.access_for("shadow"), AccessLevel::Denied(false));
        assert_eq!(catalog.grants.len(), 4);
    }
}
