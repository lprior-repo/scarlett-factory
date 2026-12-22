use super::factory_js_text::is_whitespace;
use super::factory_model_projection::{CredentialKind, CredentialScope, TenantCredentialGrant};
use super::factory_sandbox_env_input::{
    EncryptError, SecretKey,
    factory_secret_read::{ReadError, read_secret},
};
use futures_util::future::try_join_all;
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgPool, types::Json};
use thiserror::Error;

#[derive(Debug, Error)]
pub(crate) enum CredentialReadError {
    #[error("credential storage read failed: {0}")]
    Storage(#[from] sqlx::Error),
    #[error("credential secret could not be decrypted")]
    Decryption(ReadError),
    #[error("credential secret could not be encrypted")]
    Encryption(#[from] EncryptError),
    #[error("credential secret could not be serialized")]
    Serialization(#[from] serde_json::Error),
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum Scope {
    User,
    Org,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum CredentialShape {
    ApiKey { nonblank: Option<bool> },
    Oauth,
    Other,
    Null,
}

#[derive(Serialize)]
struct Record {
    provider: String,
    scope: Scope,
    refresh_failed: bool,
    #[serde(flatten)]
    credential: CredentialShape,
}

#[derive(Debug, Default)]
pub(super) struct CredentialCatalog {
    pub(super) grants: Vec<TenantCredentialGrant>,
    pub(super) status: Vec<CredentialStatus>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CredentialStatus {
    pub(super) provider: String,
    pub(super) scope: CredentialScope,
    pub(super) kind: Option<CredentialKind>,
    pub(super) api_key_nonblank: Option<bool>,
    pub(super) refresh_failed: bool,
}

#[derive(sqlx::FromRow)]
struct Row {
    provider: String,
    data: Json<Value>,
    refresh_failed: bool,
}

struct SecretRow {
    provider: String,
    scope: Scope,
    refresh_failed: bool,
    secret: Value,
}

async fn read_secret_rows(
    pool: &PgPool,
    org: &str,
    user: &str,
    key: &SecretKey,
) -> Result<Vec<SecretRow>, CredentialReadError> {
    let mine = sqlx::query_as::<_, Row>(
        "SELECT provider, data, refresh_failed_at IS NOT NULL AS refresh_failed
         FROM model_provider_credentials WHERE org_id = $1 AND user_id = $2
         ORDER BY provider",
    )
    .bind(org)
    .bind(user)
    .fetch_all(pool);
    let shared = sqlx::query_as::<_, Row>(
        "SELECT provider, data, refresh_failed_at IS NOT NULL AS refresh_failed
         FROM model_provider_credentials WHERE org_id = $1 AND user_id IS NULL
         ORDER BY provider",
    )
    .bind(org)
    .fetch_all(pool);
    let (mine, shared) = tokio::try_join!(mine, shared)?;
    mine.into_iter()
        .map(|row| (row, Scope::User))
        .chain(shared.into_iter().map(|row| (row, Scope::Org)))
        .map(|(row, scope)| {
            let secret = read_secret(key, row.data.0)
                .map_err(CredentialReadError::Decryption)?
                .value;
            Ok(SecretRow {
                provider: row.provider,
                scope,
                refresh_failed: row.refresh_failed,
                secret,
            })
        })
        .collect()
}

fn credential_shape(secret: &Value) -> CredentialShape {
    match secret.get("type").and_then(Value::as_str) {
        Some("api_key") => CredentialShape::ApiKey {
            nonblank: secret
                .get("key")
                .and_then(Value::as_str)
                .map(|key| !key.trim_matches(is_whitespace).is_empty()),
        },
        Some("oauth") => CredentialShape::Oauth,
        _ if secret.is_null() => CredentialShape::Null,
        _ => CredentialShape::Other,
    }
}

async fn read_initialized_credentials(
    pool: &PgPool,
    org: &str,
    user: &str,
    key: &SecretKey,
) -> Result<Vec<Record>, CredentialReadError> {
    Ok(read_secret_rows(pool, org, user, key)
        .await?
        .into_iter()
        .map(|row| Record {
            credential: credential_shape(&row.secret),
            provider: row.provider,
            scope: row.scope,
            refresh_failed: row.refresh_failed,
        })
        .collect())
}

pub(super) async fn provider_key(
    storage: &super::ProjectReads,
    org: &str,
    owner: Option<&str>,
    provider: &str,
) -> Result<Option<String>, CredentialReadError> {
    let row = sqlx::query_scalar::<_,Json<Value>>(
        "SELECT data FROM model_provider_credentials WHERE org_id=$1 AND user_id IS NOT DISTINCT FROM $2 AND provider=$3"
    )
    .bind(org).bind(owner).bind(provider).fetch_optional(&storage.pool).await?;
    let Some(Json(data)) = row else {
        return Ok(None);
    };
    let mut secret = read_secret(&storage.sandbox_env_key, data)
        .map_err(CredentialReadError::Decryption)?
        .value;
    if secret["type"] == "api_key"
        && let Value::String(key) = secret["key"].take()
        && !key.trim_matches(is_whitespace).is_empty()
    {
        return Ok(Some(key));
    }
    Ok(None)
}

pub(super) fn missing_key(owner: Option<&str>, provider: &str, model: &str) -> String {
    let advice = if owner.is_some() {
        "personal credentials only, so organization credentials don't apply. Connect the provider, then try again."
    } else {
        "organization credentials only, so personal provider sign-ins don't apply. Add an organization credential, then try again."
    };
    format!(
        "No usable {provider} credential is available for {provider}/{model}. This Factory uses {advice}"
    )
}

pub(super) async fn list_initialized_credentials(
    pool: &PgPool,
    org: &str,
    user: &str,
    key: &SecretKey,
) -> Result<CredentialCatalog, CredentialReadError> {
    let records = read_initialized_credentials(pool, org, user, key).await?;
    Ok(catalog_from_records(&records))
}

fn catalog_from_records(records: &[Record]) -> CredentialCatalog {
    let mut grants = Vec::new();
    let mut status = Vec::new();
    records.iter().for_each(|record| {
        let (kind, api_key_nonblank) = match &record.credential {
            CredentialShape::ApiKey { nonblank } => (Some(CredentialKind::ApiKey), *nonblank),
            CredentialShape::Oauth => (Some(CredentialKind::Oauth), None),
            CredentialShape::Other | CredentialShape::Null => (None, None),
        };
        let scope = match record.scope {
            Scope::User => CredentialScope::User,
            Scope::Org => CredentialScope::Org,
        };
        if let Some(kind) = kind {
            grants.push(TenantCredentialGrant {
                provider: record.provider.clone(),
                scope,
                kind,
            });
        }
        status.push(CredentialStatus {
            provider: record.provider.clone(),
            scope,
            kind,
            api_key_nonblank,
            refresh_failed: record.refresh_failed,
        });
    });
    CredentialCatalog { grants, status }
}

pub(super) async fn migrate_credentials(
    pool: &PgPool,
    key: &SecretKey,
) -> Result<(), CredentialReadError> {
    let ids = sqlx::query_scalar::<_, String>(
        "SELECT id::text FROM model_provider_credentials ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    try_join_all(
        ids.into_iter()
            .map(|id| async move { migrate_credential(pool, &id, key).await }),
    )
    .await?;
    Ok(())
}

async fn migrate_credential(
    pool: &PgPool,
    id: &str,
    key: &SecretKey,
) -> Result<(), CredentialReadError> {
    let mut transaction = pool.begin().await?;
    let row = sqlx::query_scalar::<_, Json<Value>>(
        "SELECT data FROM model_provider_credentials WHERE id = $1::uuid FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await?;
    if let Some(Json(data)) = row {
        let decoded = read_secret(key, data).map_err(CredentialReadError::Decryption)?;
        if decoded.needs_reencryption {
            let encrypted = key.encrypt(&decoded.value)?;
            sqlx::query("UPDATE model_provider_credentials SET data = $2 WHERE id = $1::uuid")
                .bind(id)
                .bind(Json(encrypted))
                .execute(&mut *transaction)
                .await?;
        }
    }
    transaction.commit().await?;
    Ok(())
}


