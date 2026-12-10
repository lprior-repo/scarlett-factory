//! The stored OAuth sign-in of a caller for the native model path. An expired sign-in is refreshed
//! and persisted before it is used, as the original's `getOAuthCredential` does; a failed refresh
//! persists nothing, and the sign-in is then reported as not fresh.

use chrono::Utc;
use serde_json::{Map, Value};
use sqlx::PgPool;
use sqlx::types::Json;
use thiserror::Error;

use super::factory_model_credential_write::{self, Tenant, WriteError};
use super::factory_oauth_refresh::{self, Provider};
use super::factory_sandbox_env_input::{
    SecretKey,
    factory_secret_read::{ReadError, read_secret},
};

#[derive(Debug, Error)]
pub(super) enum CredentialError {
    #[error("credential storage read failed: {0}")]
    Database(#[from] sqlx::Error),
    #[error("credential secret could not be decrypted: {0}")]
    Decryption(String),
    #[error(transparent)]
    Write(#[from] WriteError),
}

#[derive(sqlx::FromRow)]
struct Row {
    user_id: Option<String>,
    data: Json<Value>,
}

/// The caller's own sign-in for `provider`, else the org's, as the original's active account.
const STORED_OAUTH: &str = "SELECT user_id::text AS user_id, data FROM model_provider_credentials
     WHERE org_id = $1 AND provider = $2 AND (user_id = $3 OR user_id IS NULL)
     ORDER BY user_id IS NULL
     LIMIT 1";

/// A stored OAuth sign-in and whether its access token is usable now.
struct SignIn {
    credential: Value,
    fresh: bool,
}

/// Loads the stored OAuth sign-in, refreshing and persisting it when it has expired. `None` when
/// no OAuth sign-in is stored; a sign-in that cannot be refreshed comes back with `fresh` unset.
async fn stored_sign_in(
    pool: &PgPool,
    key: &SecretKey,
    org_id: &str,
    user_id: &str,
    provider_id: &str,
) -> Result<Option<SignIn>, CredentialError> {
    let Some(row) = sqlx::query_as::<_, Row>(STORED_OAUTH)
        .bind(org_id)
        .bind(provider_id)
        .bind(user_id)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    let stored = read_secret(key, row.data.0)
        .map_err(|error: ReadError| CredentialError::Decryption(error.message().into_owned()))?
        .value;
    if stored.get("type").and_then(Value::as_str) != Some("oauth") {
        return Ok(None);
    }
    let now_ms = Utc::now().timestamp_millis() as f64;
    let expires = stored.get("expires").and_then(Value::as_f64);
    if expires.is_some_and(|expires| now_ms < expires) {
        return Ok(Some(SignIn {
            credential: stored,
            fresh: true,
        }));
    }
    let Some(provider) = Provider::of_auth_id(provider_id) else {
        return Ok(Some(SignIn {
            credential: stored,
            fresh: false,
        }));
    };
    let Ok(fields) = factory_oauth_refresh::refresh(provider, &stored, now_ms).await else {
        return Ok(Some(SignIn {
            credential: stored,
            fresh: false,
        }));
    };
    let mut refreshed: Map<String, Value> = stored.as_object().cloned().unwrap_or_default();
    refreshed.extend(fields);
    let refreshed = Value::Object(refreshed);
    factory_model_credential_write::set_credential(
        pool,
        key,
        Tenant {
            org_id,
            user_id: row.user_id.as_deref(),
        },
        provider_id,
        "oauth",
        &refreshed,
    )
    .await?;
    Ok(Some(SignIn {
        credential: refreshed,
        fresh: true,
    }))
}

/// Whether the caller has a stored OAuth sign-in for `provider_id`; an expired one is refreshed
/// first, and a failed refresh still counts as stored.
pub(super) async fn refresh_stored_sign_in(
    pool: &PgPool,
    key: &SecretKey,
    org_id: &str,
    user_id: &str,
    provider_id: &str,
) -> Result<bool, CredentialError> {
    Ok(stored_sign_in(pool, key, org_id, user_id, provider_id)
        .await?
        .is_some())
}

#[allow(dead_code)] // Consumed by the model-call token path on ProviderModelsH's branch.
/// The caller's current access token for `provider_id`, refreshed and persisted when expired;
/// `None` when no OAuth sign-in is stored or it cannot be refreshed.
pub(super) async fn get_fresh_access_token(
    pool: &PgPool,
    key: &SecretKey,
    org_id: &str,
    user_id: &str,
    provider_id: &str,
) -> Result<Option<String>, CredentialError> {
    let Some(sign_in) = stored_sign_in(pool, key, org_id, user_id, provider_id).await? else {
        return Ok(None);
    };
    if !sign_in.fresh {
        return Ok(None);
    }
    Ok(sign_in
        .credential
        .get("access")
        .and_then(Value::as_str)
        .map(str::to_owned))
}
