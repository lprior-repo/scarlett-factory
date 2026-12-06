//! Model catalog's read-only view of an initialized Factory credential domain.
//!
//! The caller must already have resolved a tenant. Domain initialization and
//! OAuth refresh are separate from these reads; no secret leaves this module.

use serde::Serialize;
use serde_json::Value;
use sqlx::{PgPool, types::Json};

use super::factory_js_text::is_whitespace;
use super::factory_sandbox_env_input::{
    SecretKey,
    factory_secret_read::{ReadError, read_secret},
};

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

#[derive(Debug)]
enum CredentialReadError {
    Storage(sqlx::Error),
    Decryption(ReadError),
}

#[derive(sqlx::FromRow)]
struct Row {
    provider: String,
    data: Json<Value>,
    refresh_failed: bool,
}

async fn read_initialized_credentials(
    pool: &PgPool,
    org: &str,
    user: &str,
    key: Option<&SecretKey>,
) -> Result<Vec<Record>, CredentialReadError> {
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
    let (mine, shared) = tokio::try_join!(mine, shared).map_err(CredentialReadError::Storage)?;
    mine.into_iter()
        .map(|row| (row, Scope::User))
        .chain(shared.into_iter().map(|row| (row, Scope::Org)))
        .map(|(row, scope)| {
            let secret = read_secret(key, row.data.0)
                .map_err(CredentialReadError::Decryption)?
                .value;
            let credential = match secret.get("type").and_then(Value::as_str) {
                Some("api_key") => CredentialShape::ApiKey {
                    nonblank: secret
                        .get("key")
                        .and_then(Value::as_str)
                        .map(|key| !key.trim_matches(is_whitespace).is_empty()),
                },
                Some("oauth") => CredentialShape::Oauth,
                _ if secret.is_null() => CredentialShape::Null,
                _ => CredentialShape::Other,
            };
            Ok(Record {
                provider: row.provider,
                scope,
                refresh_failed: row.refresh_failed,
                credential,
            })
        })
        .collect()
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL oracle and its exact receipts"]
async fn matches_installed_factory_credential_reads() {
    use serde::Deserialize;
    use serde_json::json;
    use sqlx::postgres::PgPoolOptions;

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
    let receipt = std::env::var_os("SCARLETT_CREDENTIAL_READ_RECEIPTS").expect("receipt path");
    let bytes = std::fs::read(receipt).expect("read synthetic receipts");
    let cases: Vec<Case> = serde_json::from_slice(&bytes).expect("valid synthetic receipts");
    assert!(!cases.is_empty());
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(DB)
        .await
        .expect("connect to disposable database");
    let key = SecretKey::from_config(FIXTURE_KEY).expect("fixture key is exactly 32 bytes");
    let count = cases.len();
    for case in cases {
        let actual =
            match read_initialized_credentials(&pool, &case.org, &case.user, Some(&key)).await {
                Ok(records) => serde_json::to_value(records).expect("redacted records are JSON"),
                Err(CredentialReadError::Decryption(error)) => {
                    json!({"error": match error {
                        ReadError::InvalidEnvelope => "invalid_envelope",
                        ReadError::MissingKey => "missing_key",
                        ReadError::WrongKey | ReadError::UnknownKeyId(_) => "wrong_key",
                    }})
                }
                Err(CredentialReadError::Storage(error)) => {
                    panic!("could not read disposable credential rows: {error}")
                }
            };
        assert_eq!(actual, case.expected, "{}", case.name);
    }
    println!("Matched {count} installed Factory PostgreSQL credential-read cases");
}
