//! Tenant credential writes, mirroring `setCredential` and `removeCredential` in
//! `storage/domains/credentials/base.js`. Values are encrypted with the primary key, as the
//! installed domain does. A tenant is `(org, provider)` for an org row or `(org, user, provider)`.

use serde_json::Value;
use sqlx::PgPool;
use sqlx::types::Json;
use thiserror::Error;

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
    /// `None` is the org-wide row.
    pub user_id: Option<&'a str>,
}

/// `setCredential`: update the tenant's row when one exists, otherwise insert it. An insert that
/// loses a race to a concurrent insert is retried once, as the installed domain does.
pub(super) async fn set_credential(
    pool: &PgPool,
    key: &SecretKey,
    tenant: Tenant<'_>,
    provider: &str,
    credential_type: &str,
    credential: &Value,
) -> Result<(), WriteError> {
    let encrypted = Json(key.encrypt(credential)?);
    let mut last_error = None;
    for _ in 0..2 {
        let updated = sqlx::query(
            "UPDATE model_provider_credentials
             SET type = $4, data = $5, updated_at = now(), refresh_failed_at = NULL
             WHERE org_id = $1 AND provider = $2 AND user_id IS NOT DISTINCT FROM $3",
        )
        .bind(tenant.org_id)
        .bind(provider)
        .bind(tenant.user_id)
        .bind(credential_type)
        .bind(&encrypted)
        .execute(pool)
        .await?
        .rows_affected();
        if updated > 0 {
            return Ok(());
        }
        let inserted = sqlx::query(
            "INSERT INTO model_provider_credentials
                (id, org_id, user_id, provider, type, data, created_at, updated_at)
             VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, now(), now())",
        )
        .bind(tenant.org_id)
        .bind(tenant.user_id)
        .bind(provider)
        .bind(credential_type)
        .bind(&encrypted)
        .execute(pool)
        .await;
        match inserted {
            Ok(_) => return Ok(()),
            Err(error) if is_unique_violation(&error) => last_error = Some(error),
            Err(error) => return Err(error.into()),
        }
    }
    Err(last_error.map_or(
        WriteError::Database(sqlx::Error::RowNotFound),
        WriteError::from,
    ))
}

/// `removeCredential`: true when a row was removed.
pub(super) async fn remove_credential(
    pool: &PgPool,
    tenant: Tenant<'_>,
    provider: &str,
) -> Result<bool, sqlx::Error> {
    let removed = sqlx::query(
        "DELETE FROM model_provider_credentials
         WHERE org_id = $1 AND provider = $2 AND user_id IS NOT DISTINCT FROM $3",
    )
    .bind(tenant.org_id)
    .bind(provider)
    .bind(tenant.user_id)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(removed > 0)
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.is_unique_violation())
}
