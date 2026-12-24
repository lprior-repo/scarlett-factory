use serde_json::Value;
use sqlx::types::Json;
use sqlx::{PgPool, Postgres, Transaction};
use thiserror::Error;

use super::factory_model_projection::get_auth_provider_id;
use super::factory_sandbox_env_input::{EncryptError, SecretKey};

#[derive(Debug, Error)]
pub(super) enum WriteError {
    #[error("credential storage write failed: {0}")]
    Database(#[from] sqlx::Error),
    #[error("credential secret could not be encrypted")]
    Encryption(#[from] EncryptError),
    #[error("credential secret could not be serialized")]
    Serialization(#[from] serde_json::Error),
}

#[derive(Clone, Copy)]
pub(super) struct Tenant<'a> {
    pub org_id: &'a str,
    pub user_id: Option<&'a str>,
}

pub(super) async fn finish_oauth(
    pool: &PgPool,
    key: &SecretKey,
    tenant: Tenant<'_>,
    provider: &str,
    session_id: &str,
    credential: &Value,
) -> Result<bool, WriteError> {
    let mut tx = pool.begin().await?;
    let consumed = sqlx::query("DELETE FROM oauth_login_sessions WHERE session_id = $1")
        .bind(session_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if consumed == 0 {
        tx.rollback().await?;
        return Ok(false);
    }

    let encrypted = Json(key.encrypt(credential)?);
    let query = if tenant.user_id.is_some() {
        "INSERT INTO model_provider_credentials
            (id, org_id, user_id, provider, type, data, created_at, updated_at)
         VALUES (gen_random_uuid(), $1, $2, $3, 'oauth', $4, now(), now())
         ON CONFLICT (org_id, user_id, provider) WHERE user_id IS NOT NULL
         DO UPDATE SET type = EXCLUDED.type, data = EXCLUDED.data,
                       updated_at = now(), refresh_failed_at = NULL"
    } else {
        "INSERT INTO model_provider_credentials
            (id, org_id, user_id, provider, type, data, created_at, updated_at)
         VALUES (gen_random_uuid(), $1, $2, $3, 'oauth', $4, now(), now())
         ON CONFLICT (org_id, provider) WHERE user_id IS NULL
         DO UPDATE SET type = EXCLUDED.type, data = EXCLUDED.data,
                       updated_at = now(), refresh_failed_at = NULL"
    };
    sqlx::query(query)
        .bind(tenant.org_id)
        .bind(tenant.user_id)
        .bind(provider)
        .bind(encrypted)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

pub(super) async fn remove_oauth(
    pool: &PgPool,
    tenant: Tenant<'_>,
    provider: &str,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    remove_credential_in(&mut tx, tenant, provider).await?;
    tx.commit().await
}

/// Deletes a provider's credential together with its pending logins, which could otherwise put
/// one back. The logins go first: that waits for a login that is just finishing.
pub(super) async fn remove_credential_in(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Tenant<'_>,
    provider: &str,
) -> Result<(), sqlx::Error> {
    let provider = get_auth_provider_id(provider);
    let alias = ["openai", "kimi-code-plan-cn"]
        .into_iter()
        .find(|alias| get_auth_provider_id(alias) == provider);
    sqlx::query(
        "DELETE FROM oauth_login_sessions
         WHERE org_id = $1 AND (provider = $2 OR provider = $4)
           AND (($3::text IS NULL AND credential_scope = 'org')
             OR (user_id = $3 AND credential_scope IS DISTINCT FROM 'org'))",
    )
    .bind(tenant.org_id)
    .bind(provider)
    .bind(tenant.user_id)
    .bind(alias)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "DELETE FROM model_provider_credentials
         WHERE org_id = $1 AND provider = $2 AND user_id IS NOT DISTINCT FROM $3",
    )
    .bind(tenant.org_id)
    .bind(provider)
    .bind(tenant.user_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
