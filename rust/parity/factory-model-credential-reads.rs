use std::collections::BTreeMap;

use super::factory_js_text::is_whitespace;
use super::factory_model_projection::{
    AccessLevel, AccessName, CredentialKind, CredentialScope, TenantCredentialGrant,
};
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
impl CredentialCatalog {
    pub(super) fn access_for(&self, provider: &str, scopes: &[CredentialScope]) -> AccessLevel {
        let record = scopes.iter().find_map(|scope| {
            self.status
                .iter()
                .find(|record| record.provider == provider && record.scope == *scope)
        });
        match record {
            Some(record) if record.kind == Some(CredentialKind::Oauth) => {
                AccessLevel::Level(AccessName::Oauth)
            }
            Some(record)
                if record.kind == Some(CredentialKind::ApiKey)
                    && record.api_key_nonblank == Some(true) =>
            {
                AccessLevel::Level(AccessName::Apikey)
            }
            _ => AccessLevel::Denied(false),
        }
    }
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
         FROM model_provider_credentials WHERE org_id = $1 AND user_id = $2",
    )
    .bind(org)
    .bind(user)
    .fetch_all(pool);
    let shared = sqlx::query_as::<_, Row>(
        "SELECT provider, data, refresh_failed_at IS NOT NULL AS refresh_failed
         FROM model_provider_credentials WHERE org_id = $1 AND user_id IS NULL",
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

pub(crate) async fn read_credential_snapshot(
    pool: &PgPool,
    org: &str,
    user: &str,
    key: &SecretKey,
    scope: CredentialScope,
) -> Result<BTreeMap<String, Value>, CredentialReadError> {
    let mut snapshot = BTreeMap::new();
    for row in read_secret_rows(pool, org, user, key).await? {
        let row_scope = match row.scope {
            Scope::User => CredentialScope::User,
            Scope::Org => CredentialScope::Org,
        };
        if row_scope == scope {
            snapshot.insert(row.provider, row.secret);
        }
    }
    Ok(snapshot)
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

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL oracle and its exact receipts"]
async fn matches_installed_factory_credential_reads() {
    use serde::Deserialize;
    use serde_json::json;
    use sqlx::postgres::PgPoolOptions;
    use sqlx::types::Json;

    #[derive(Deserialize)]
    struct Case {
        name: String,
        org: String,
        user: String,
        expected: Value,
    }

    const DB: &str = "postgres://factory:factory@127.0.0.1:54339/scarlett_credential_reads";
    const FIXTURE_KEY: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";
    assert_eq!(
        std::env::var("SCARLETT_CREDENTIAL_READ_DB").as_deref(),
        Ok(DB)
    );
    let receipts = include_str!("factory-model-credential-reads-original.jsonl");
    let cases: Vec<Case> = receipts
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str(line).expect("valid synthetic receipt"))
        .collect();
    assert!(!cases.is_empty());
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(DB)
        .await
        .expect("connect to disposable database");
    let key = SecretKey::from_config(FIXTURE_KEY).expect("fixture key is exactly 32 bytes");
    let other_key = SecretKey::from_config("AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=")
        .expect("second fixture key is exactly 32 bytes");
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS model_provider_credentials (
            id UUID PRIMARY KEY,
            org_id TEXT NOT NULL,
            user_id TEXT,
            provider TEXT NOT NULL,
            type TEXT NOT NULL,
            data JSONB NOT NULL,
            created_at TIMESTAMPTZ NOT NULL,
            updated_at TIMESTAMPTZ NOT NULL,
            refresh_failed_at TIMESTAMPTZ
        )",
    )
    .execute(&pool)
    .await
    .expect("create disposable credential fixture table");
    sqlx::query("DELETE FROM model_provider_credentials WHERE org_id IN ('catalog-test-org-a', 'catalog-test-org-b')")
        .execute(&pool)
        .await
        .expect("clear this replay's disposable credential rows");
    async fn insert(
        pool: &sqlx::PgPool,
        id: u32,
        org: &str,
        user: Option<&str>,
        provider: &str,
        data: Value,
        refresh_failed: bool,
    ) {
        sqlx::query(
            "INSERT INTO model_provider_credentials
             (id, org_id, user_id, provider, type, data, created_at, updated_at, refresh_failed_at)
             VALUES ($1::uuid, $2, $3, $4, 'fixture', $5, '2026-01-02T03:04:05Z', '2026-01-02T03:04:05Z',
                     CASE WHEN $6 THEN '2026-01-02T03:04:05Z'::timestamptz END)",
        )
        .bind(format!("00000000-0000-4000-8000-{id:012x}"))
        .bind(org)
        .bind(user)
        .bind(provider)
        .bind(Json(data))
        .bind(refresh_failed)
        .execute(pool)
        .await
        .expect("insert original disposable credential fixture row");
    }
    async fn encrypted(key: &SecretKey, value: Value) -> Value {
        Value::String(key.encrypt(&value).expect("encrypt original fixture value"))
    }
    let org_a = "catalog-test-org-a";
    let org_b = "catalog-test-org-b";
    let user = "same-user-in-two-organizations";
    for (id, org, owner, provider, value, refresh_failed) in [
        (
            1,
            org_a,
            Some(user),
            "anthropic",
            json!({"type":"oauth","expires":0,"refresh":"fixture-not-a-token"}),
            true,
        ),
        (
            2,
            org_a,
            Some(user),
            "openai-codex",
            json!({"type":"api_key","key":"\u{FEFF}\u{00a0}\t\u{3000}"}),
            false,
        ),
        (
            3,
            org_a,
            Some(user),
            "custom-provider",
            json!({"type":"api_key","key":12345}),
            false,
        ),
        (
            4,
            org_a,
            None,
            "openai-codex",
            json!({"type":"api_key","key":"fixture-not-a-key"}),
            false,
        ),
        (
            5,
            org_a,
            None,
            "deepseek",
            json!({"type":"api_key","key":"\u{0085}"}),
            false,
        ),
        (6, org_a, None, "zai", json!({"type":"unrecognized"}), false),
        (
            7,
            org_a,
            Some("catalog-colleague"),
            "xai",
            json!({"type":"api_key","key":"another-person-synthetic-key"}),
            false,
        ),
        (
            8,
            org_b,
            None,
            "github-copilot",
            json!({"type":"oauth"}),
            false,
        ),
        (
            9,
            org_b,
            Some(user),
            "google",
            json!({"type":"api_key","key":"different-organization-synthetic-key"}),
            false,
        ),
    ] {
        insert(
            &pool,
            id,
            org,
            owner,
            provider,
            encrypted(&key, value).await,
            refresh_failed,
        )
        .await;
    }
    insert(
        &pool,
        10,
        org_b,
        Some(user),
        "legacy-object",
        json!({"type":"api_key","key":"nonempty-legacy-object"}),
        false,
    )
    .await;
    let wrapped = key
        .encrypt(&json!({"type":"api_key","key":"fixture-wrapped"}))
        .expect("encrypt wrapped legacy fixture");
    insert(
        &pool,
        11,
        org_b,
        Some(user),
        "legacy-wrapped",
        Value::String(serde_json::to_string(&wrapped).expect("serialize wrapped legacy fixture")),
        false,
    )
    .await;
    insert(
        &pool,
        12,
        org_b,
        Some(user),
        "legacy-null",
        encrypted(&key, Value::Null).await,
        false,
    )
    .await;
    insert(
        &pool,
        13,
        org_a,
        Some("different-key"),
        "unknown",
        encrypted(
            &other_key,
            json!({"type":"api_key","key":"unreadable-synthetic-value"}),
        )
        .await,
        false,
    )
    .await;
    insert(
        &pool,
        14,
        org_a,
        Some("bad-envelope"),
        "invalid",
        Value::String("mastra:factory-secret:v1:bm90IGFuIGVudmVsb3Bl".to_owned()),
        false,
    )
    .await;
    let count = cases.len();
    for case in cases {
        let actual = match read_initialized_credentials(&pool, &case.org, &case.user, &key).await {
            Ok(records) => serde_json::to_value(records).expect("redacted records are JSON"),
            Err(CredentialReadError::Decryption(error)) => {
                json!({"error": match error {
                    ReadError::InvalidEnvelope => "invalid_envelope",
                    ReadError::WrongKey => "wrong_key",
                    ReadError::UnknownKeyId(_) => "unknown_key_id",
                }})
            }
            Err(CredentialReadError::Storage(error)) => {
                panic!("could not read disposable credential rows: {error}")
            }
            Err(CredentialReadError::Encryption(_))
            | Err(CredentialReadError::Serialization(_)) => {
                panic!("unexpected credential migration error during read")
            }
        };
        assert_eq!(actual, case.expected, "{}", case.name);
    }
    println!("Matched {count} installed Factory PostgreSQL credential-read cases");
}
