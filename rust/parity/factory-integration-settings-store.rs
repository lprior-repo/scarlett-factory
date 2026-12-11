use chrono::{DateTime, SubsecRound, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use sqlx::types::Json;

use super::SandboxEnvKey;
use super::factory_sandbox_env_input::factory_secret_read::{ReadError, read_secret};

#[derive(Clone, Copy)]
pub(in crate::units) struct Scope<'a> {
    pub(in crate::units) integration_id: &'a str,
    pub(in crate::units) org_id: &'a str,
    pub(in crate::units) user_id: &'a str,
}

#[derive(Debug)]
pub(in crate::units) enum SettingsError {
    Sql(sqlx::Error),
    Decrypt(ReadError),
    Encrypt,
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sql(error) => write!(f, "integration settings storage failed: {error}"),
            Self::Decrypt(error) => f.write_str(&error.message()),
            Self::Encrypt => f.write_str("could not encrypt integration settings"),
        }
    }
}

impl std::error::Error for SettingsError {}

impl From<sqlx::Error> for SettingsError {
    fn from(error: sqlx::Error) -> Self {
        Self::Sql(error)
    }
}

pub(in crate::units) async fn get(
    pool: &PgPool,
    key: &SandboxEnvKey,
    scope: Scope<'_>,
) -> Result<Option<Value>, SettingsError> {
    let stored = sqlx::query_scalar::<_, Json<Value>>(
        "SELECT config FROM integration_settings \
         WHERE integration_id = $1 AND org_id = $2 AND user_id = $3",
    )
    .bind(scope.integration_id)
    .bind(scope.org_id)
    .bind(scope.user_id)
    .fetch_optional(pool)
    .await?;
    match stored {
        None => Ok(None),
        Some(Json(stored)) => read_secret(key, stored)
            .map(|secret| Some(secret.value))
            .map_err(SettingsError::Decrypt),
    }
}

pub(in crate::units) async fn save<T: Serialize + ?Sized>(
    pool: &PgPool,
    key: &SandboxEnvKey,
    scope: Scope<'_>,
    config: &T,
) -> Result<(), SettingsError> {
    let encrypted = key.encrypt(config).map_err(|_| SettingsError::Encrypt)?;
    let mut retried = false;
    loop {
        let now: DateTime<Utc> = Utc::now().trunc_subsecs(3);
        let updated = sqlx::query(
            "UPDATE integration_settings SET config = $4, updated_at = $5 \
             WHERE integration_id = $1 AND org_id = $2 AND user_id = $3",
        )
        .bind(scope.integration_id)
        .bind(scope.org_id)
        .bind(scope.user_id)
        .bind(Json(&encrypted))
        .bind(now)
        .execute(pool)
        .await?
        .rows_affected();
        if updated > 0 {
            return Ok(());
        }
        let inserted = sqlx::query(
            "INSERT INTO integration_settings \
                 (id, integration_id, org_id, user_id, config, created_at, updated_at) \
             VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $5)",
        )
        .bind(scope.integration_id)
        .bind(scope.org_id)
        .bind(scope.user_id)
        .bind(Json(&encrypted))
        .bind(now)
        .execute(pool)
        .await;
        match inserted {
            Ok(_) => return Ok(()),
            Err(error) if !retried && is_unique_violation(&error) => retried = true,
            Err(error) => return Err(error.into()),
        }
    }
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(sqlx::error::DatabaseError::code)
        .as_deref()
        == Some("23505")
}
