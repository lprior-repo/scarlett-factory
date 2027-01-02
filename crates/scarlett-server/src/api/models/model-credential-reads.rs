use super::factory_js_text::is_whitespace;
use super::model_projection::{CredentialKind, CredentialScope, TenantCredentialGrant};
use super::sandbox_env_input::{
    EncryptError, SecretKey,
    secret_read::{ReadError, read_secret},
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
    #[error("credential vault read failed: {0}")]
    Vault(#[from] scarlett_runtime::api_vault::VaultError),
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Scope {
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

pub(super) struct SecretRow {
    pub(super) provider: String,
    pub(super) scope: Scope,
    pub(super) refresh_failed: bool,
    pub(super) secret: Value,
}

pub(super) async fn read_secret_rows(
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

/// Decrypted provider credentials for one project, with personal rows first so
/// callers can apply personal-over-organization precedence. `issue` marks a
/// credential that cannot be used for provider HTTP calls yet.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct ProjectCredential {
    pub(super) provider: String,
    pub(super) personal: bool,
    pub(super) api_key: Option<String>,
    pub(super) issue: Option<String>,
}

impl std::fmt::Debug for ProjectCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ProjectCredential")
            .field("provider", &self.provider).field("personal", &self.personal).finish_non_exhaustive()
    }
}

#[cfg(test)]
#[test]
fn project_credential_debug_omits_secret_and_provider_diagnostic() {
    let credential = ProjectCredential {
        provider: "test-provider".to_owned(), personal: true,
        api_key: Some("secret-project-fixture".to_owned()),
        issue: Some("diagnostic-echoed-secret-fixture".to_owned()),
    };
    let debug = format!("{credential:?} {credential:#?}");
    assert!(debug.contains("test-provider"));
    assert!(!debug.contains("secret-project-fixture"));
    assert!(!debug.contains("diagnostic-echoed-secret-fixture"));
}

pub(super) async fn project_credentials(
    storage: &super::ProjectReads,
    org: &str,
    user: &str,
    personal_only: bool,
) -> Result<Vec<ProjectCredential>, CredentialReadError> {
    let rows = read_secret_rows(&storage.pool, org, user, &storage.sandbox_env_key).await?;
    Ok(rows
        .into_iter()
        .filter(|row| !personal_only || matches!(row.scope, Scope::User))
        .map(|row| {
            let api_key = match row.secret.get("type").and_then(Value::as_str) {
                Some("api_key") => row
                    .secret
                    .get("key")
                    .and_then(Value::as_str)
                    .filter(|key| !key.trim_matches(is_whitespace).is_empty())
                    .map(str::to_owned),
                _ => None,
            };
            let issue = if row.refresh_failed {
                Some(format!(
                    "Credential refresh failed for {}; reconnect the provider to continue.",
                    row.provider
                ))
            } else if api_key.is_none() {
                Some(format!(
                    "{} credentials are not an API key; connect an API key for server-side inference.",
                    row.provider
                ))
            } else {
                None
            };
            ProjectCredential {
                provider: row.provider,
                personal: matches!(row.scope, Scope::User),
                api_key,
                issue,
            }
        })
        .collect())
}

fn vault_provider_name(provider: &str) -> Option<&'static str> {
    match provider {
        "anthropic" => Some("ANTHROPIC_API_KEY"),
        "openai" => Some("OPENAI_API_KEY"),
        "moonshot" => Some("MOONSHOT_API_KEY"),
        "deepseek" => Some("DEEPSEEK_API_KEY"),
        "groq" => Some("GROQ_API_KEY"),
        "openrouter" => Some("OPENROUTER_API_KEY"),
        "xai" => Some("XAI_API_KEY"),
        "mistral" => Some("MISTRAL_API_KEY"),
        "together" => Some("TOGETHER_API_KEY"),
        "fireworks" => Some("FIREWORKS_API_KEY"),
        "cerebras" => Some("CEREBRAS_API_KEY"),
        "gemini" | "google" => Some("GEMINI_API_KEY"),
        _ => None,
    }
}

async fn organization_vault_key(
    storage: &super::ProjectReads,
    org: &str,
    provider: &str,
) -> Result<Option<String>, CredentialReadError> {
    let Some(name) = vault_provider_name(provider) else {
        return Ok(None);
    };
    let Some(raw) = crate::launch_environment::var("FACTORY_CREDENTIAL_ENCRYPTION_KEY") else {
        return Ok(None);
    };
    let vault =
        scarlett_runtime::api_vault::VaultStore::from_config_key(storage.pool.clone(), &raw)?;
    let scope = scarlett_runtime::api_vault::VaultScope::new(org, org)?;
    vault
        .secret_value(&scope, name)
        .await
        .map_err(CredentialReadError::from)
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
        return if owner.is_none() {
            organization_vault_key(storage, org, provider).await
        } else {
            Ok(None)
        };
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
    if owner.is_none() {
        return organization_vault_key(storage, org, provider).await;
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
