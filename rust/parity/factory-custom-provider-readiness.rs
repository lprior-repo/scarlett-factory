//! PostgreSQL readiness and legacy-secret migration for Factory custom providers.
//!
//! Mirrors the installed `@mastra/factory` custom-providers `init()` contract:
//! ensure both collections, then migrate every non-null key/header secret. A
//! bad secret in either owner collection fails readiness; callers must not
//! cache that failure as initialized, so a later `init` retries the operation.
//! PostgreSQL row locks serialize migration with edits and with other inits.

use serde_json::{Value, json};

use super::{
    SandboxEnvKey,
    factory_sandbox_env_input::factory_secret_read::{self, ReadError},
};
use futures_util::StreamExt;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use thiserror::Error;

pub const ORG_TABLE: &str = "custom_providers";
pub const USER_TABLE: &str = "user_custom_providers";

/// Result of decoding a stored value using the configured current key.
#[derive(Debug, Clone, PartialEq)]
pub struct Decoded<T> {
    pub value: T,
    pub needs_reencryption: bool,
}

/// Small synchronous crypto port; no cipher or async runtime is imposed here.
pub trait SecretCrypto {
    type Error;

    fn decrypt(&self, stored: &str) -> Result<Decoded<Value>, Self::Error>;
    fn encrypt(&self, value: &Value) -> Result<String, Self::Error>;
}

#[derive(Debug, Error)]
pub enum FactorySecretError {
    #[error("could not read Factory secret ({0:?})")]
    Read(ReadError),
    #[error("could not encrypt Factory secret")]
    Encrypt,
    #[error("could not serialize plaintext Factory secret: {0}")]
    Serialize(serde_json::Error),
}

#[derive(Clone)]
pub struct FactorySecretCrypto {
    key: Option<SandboxEnvKey>,
}

impl FactorySecretCrypto {
    pub fn new(key: Option<SandboxEnvKey>) -> Self {
        Self { key }
    }
}

impl SecretCrypto for FactorySecretCrypto {
    type Error = FactorySecretError;

    fn decrypt(&self, stored: &str) -> Result<Decoded<Value>, Self::Error> {
        let decoded =
            factory_secret_read::read_secret(self.key.as_ref(), Value::String(stored.to_owned()))
                .map_err(FactorySecretError::Read)?;
        Ok(Decoded {
            value: decoded.value,
            needs_reencryption: decoded.needs_reencryption,
        })
    }

    fn encrypt(&self, value: &Value) -> Result<String, Self::Error> {
        match self.key.as_ref() {
            Some(key) => key.encrypt(value).map_err(|_| FactorySecretError::Encrypt),
            None => serde_json::to_string(value).map_err(FactorySecretError::Serialize),
        }
    }
}

#[derive(Debug, Error)]
pub enum InitError<E> {
    #[error("custom-provider database operation failed: {0}")]
    Database(#[from] sqlx::Error),
    #[error("custom-provider secret could not be decrypted or encrypted")]
    Secret(E),
    #[error("custom-provider migration driver stopped before reporting readiness")]
    DriverStopped,
}

#[derive(sqlx::FromRow)]
struct StoredSecrets {
    api_key: Option<String>,
    headers: Option<String>,
}

/// The schema columns and unique indexes are the installed domain's exact two
/// collection definitions, expressed as PostgreSQL DDL for this adapter.
pub async fn ensure_schemas(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS custom_providers (
            id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL,
            provider_id text NOT NULL, name text NOT NULL, url text NOT NULL,
            api_key text NULL, auth_scheme text NULL, headers text NULL,
            last_check jsonb NULL, models jsonb NOT NULL,
            created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
        )",
    )
    .execute(&mut *connection)
    .await?;
    evolve_columns(
        connection,
        ORG_TABLE,
        &[
            ("org_id", "TEXT NOT NULL"),
            ("created_by", "TEXT NOT NULL"),
            ("provider_id", "TEXT NOT NULL"),
            ("name", "TEXT NOT NULL"),
            ("url", "TEXT NOT NULL"),
            ("api_key", "TEXT"),
            ("auth_scheme", "TEXT"),
            ("headers", "TEXT"),
            ("last_check", "JSONB"),
            ("models", "JSONB NOT NULL"),
            ("created_at", "TIMESTAMPTZ NOT NULL"),
            ("updated_at", "TIMESTAMPTZ NOT NULL"),
        ],
    )
    .await?;
    sqlx::query(
        "CREATE UNIQUE INDEX IF NOT EXISTS custom_providers_org_provider_key
         ON custom_providers (org_id, provider_id)",
    )
    .execute(&mut *connection)
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS user_custom_providers (
            id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL,
            provider_id text NOT NULL, name text NOT NULL, url text NOT NULL,
            api_key text NULL, auth_scheme text NULL, headers text NULL,
            last_check jsonb NULL, models jsonb NOT NULL,
            created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL,
            user_id text NOT NULL
        )",
    )
    .execute(&mut *connection)
    .await?;
    evolve_columns(
        connection,
        USER_TABLE,
        &[
            ("org_id", "TEXT NOT NULL"),
            ("created_by", "TEXT NOT NULL"),
            ("provider_id", "TEXT NOT NULL"),
            ("name", "TEXT NOT NULL"),
            ("url", "TEXT NOT NULL"),
            ("api_key", "TEXT"),
            ("auth_scheme", "TEXT"),
            ("headers", "TEXT"),
            ("last_check", "JSONB"),
            ("models", "JSONB NOT NULL"),
            ("created_at", "TIMESTAMPTZ NOT NULL"),
            ("updated_at", "TIMESTAMPTZ NOT NULL"),
            ("user_id", "TEXT NOT NULL"),
        ],
    )
    .await?;
    sqlx::query(
        "CREATE UNIQUE INDEX IF NOT EXISTS user_custom_providers_owner_provider_key
         ON user_custom_providers (org_id, user_id, provider_id)",
    )
    .execute(&mut *connection)
    .await?;
    Ok(())
}

async fn evolve_columns(
    connection: &mut PgConnection,
    table: &str,
    columns: &[(&str, &str)],
) -> Result<(), sqlx::Error> {
    for (name, ddl) in columns {
        let query = format!("ALTER TABLE {table} ADD COLUMN IF NOT EXISTS {name} {ddl}");
        sqlx::query(&query).execute(&mut *connection).await?;
    }
    Ok(())
}

/// Owner for collection drivers that may outlive a failed/cancelled readiness
/// request. Call `drain` during orderly shutdown to join all retained drivers.
#[derive(Default)]
pub struct ReadinessOwner {
    drivers: tokio::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl ReadinessOwner {
    pub async fn drain(&self) -> Result<(), tokio::task::JoinError> {
        let drivers = {
            let mut retained = self.drivers.lock().await;
            std::mem::take(&mut *retained)
        };
        let mut failure = None;
        for driver in drivers {
            if let Err(error) = driver.await {
                if failure.is_none() {
                    failure = Some(error);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

/// Schema DDL commits independently; collections then run in source order.
/// Each row has its own transaction. A failed request receives its collection's
/// first error promptly while its retained driver drains sibling row writes.
pub async fn init<C>(
    owner: &ReadinessOwner,
    pool: &PgPool,
    crypto: std::sync::Arc<C>,
) -> Result<(), InitError<C::Error>>
where
    C: SecretCrypto + Send + Sync + 'static,
    C::Error: Send + 'static,
{
    let mut schema_tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('factory:custom-providers:schema'))")
        .execute(&mut *schema_tx)
        .await?;
    ensure_schemas(&mut schema_tx).await?;
    schema_tx.commit().await?;
    initialize_collection(owner, pool, ORG_TABLE, std::sync::Arc::clone(&crypto)).await?;
    initialize_collection(owner, pool, USER_TABLE, crypto).await
}

async fn initialize_collection<C>(
    owner: &ReadinessOwner,
    pool: &PgPool,
    table: &'static str,
    crypto: std::sync::Arc<C>,
) -> Result<(), InitError<C::Error>>
where
    C: SecretCrypto + Send + Sync + 'static,
    C::Error: Send + 'static,
{
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let mut drivers = owner.drivers.lock().await;
    drivers.retain(|driver| !driver.is_finished());
    let driver = tokio::spawn(migrate_collection(
        pool.clone(),
        table,
        crypto,
        Some(sender),
    ));
    drivers.push(driver);
    drop(drivers);
    receiver.await.map_err(|_| InitError::DriverStopped)?
}

async fn migrate_collection<C>(
    pool: PgPool,
    table: &'static str,
    crypto: std::sync::Arc<C>,
    mut response: Option<tokio::sync::oneshot::Sender<Result<(), InitError<C::Error>>>>,
) where
    C: SecretCrypto + Send + Sync + 'static,
    C::Error: Send + 'static,
{
    let select = format!(
        "SELECT id::text FROM {table} WHERE api_key IS NOT NULL OR headers IS NOT NULL ORDER BY id"
    );
    let rows: Vec<String> = match sqlx::query_scalar(&select).fetch_all(&pool).await {
        Ok(rows) => rows,
        Err(error) => {
            send_first_error(&mut response, Some(InitError::Database(error)));
            return;
        }
    };
    futures_util::stream::iter(rows)
        .map(|id| {
            let pool = pool.clone();
            let crypto = std::sync::Arc::clone(&crypto);
            async move { migrate_one(&pool, table, &id, crypto.as_ref()).await }
        })
        .buffer_unordered(pool.options().get_max_connections().max(1) as usize)
        .for_each(|result| {
            send_first_error(&mut response, result.err());
            futures_util::future::ready(())
        })
        .await;
    if let Some(sender) = response {
        match sender.send(Ok(())) {
            Ok(()) | Err(Ok(())) => {}
            Err(Err(_failure)) => {}
        }
    }
}

fn send_first_error<E>(
    response: &mut Option<tokio::sync::oneshot::Sender<Result<(), InitError<E>>>>,
    error: Option<InitError<E>>,
) {
    if let Some(error) = error {
        if let Some(sender) = response.take() {
            match sender.send(Err(error)) {
                Ok(()) => {}
                Err(Err(_failure)) => {}
                Err(Ok(())) => {}
            }
        }
    }
}

async fn migrate_one<C: SecretCrypto>(
    pool: &PgPool,
    table: &'static str,
    id: &str,
    crypto: &C,
) -> Result<(), InitError<C::Error>> {
    let mut transaction = pool.begin().await?;
    migrate_row(&mut transaction, table, id, crypto).await?;
    transaction.commit().await?;
    Ok(())
}

async fn migrate_row<C: SecretCrypto>(
    transaction: &mut Transaction<'_, Postgres>,
    table: &'static str,
    id: &str,
    crypto: &C,
) -> Result<(), InitError<C::Error>> {
    let select = format!("SELECT api_key, headers FROM {table} WHERE id = $1::uuid FOR UPDATE");
    let Some(row) = sqlx::query_as::<_, StoredSecrets>(&select)
        .bind(id)
        .fetch_optional(&mut **transaction)
        .await?
    else {
        return Ok(());
    };
    let (key_changed, key) = match row.api_key {
        Some(stored) => migrate_value(crypto, &stored, true)?,
        None => (false, None),
    };
    let (headers_changed, headers) = match row.headers {
        Some(stored) => migrate_value(crypto, &stored, false)?,
        None => (false, None),
    };
    if key_changed || headers_changed {
        let update = format!(
            "UPDATE {table} SET api_key = CASE WHEN $2 THEN $3 ELSE api_key END,
             headers = CASE WHEN $4 THEN $5 ELSE headers END WHERE id = $1::uuid"
        );
        sqlx::query(&update)
            .bind(id)
            .bind(key_changed)
            .bind(key)
            .bind(headers_changed)
            .bind(headers)
            .execute(&mut **transaction)
            .await?;
    }
    Ok(())
}

fn migrate_value<C: SecretCrypto>(
    crypto: &C,
    stored: &str,
    api_key: bool,
) -> Result<(bool, Option<String>), InitError<C::Error>> {
    let decoded = crypto.decrypt(stored).map_err(InitError::Secret)?;
    if !decoded.needs_reencryption {
        return Ok((false, None));
    }
    let value = if api_key && !decoded.value.is_string() {
        Value::String(stored.to_owned())
    } else if api_key {
        decoded.value
    } else {
        normalize_headers(decoded.value)
    };
    if !api_key && value.as_array().is_some_and(Vec::is_empty) {
        return Ok((true, None));
    }
    crypto
        .encrypt(&value)
        .map(|encrypted| (true, Some(encrypted)))
        .map_err(InitError::Secret)
}

fn normalize_headers(value: Value) -> Value {
    Value::Array(
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|header| {
                let name = header.get("name").and_then(Value::as_str)?;
                let value = header.get("value").and_then(Value::as_str)?;
                let secret = header.get("secret") != Some(&Value::Bool(false));
                Some(json!({"name": name, "value": value, "secret": secret}))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_crypto() -> FactorySecretCrypto {
        use base64::Engine;

        let encoded = base64::engine::general_purpose::STANDARD_NO_PAD.encode([7_u8; 32]);
        let key = SandboxEnvKey::from_config(&encoded).expect("valid synthetic primary key");
        FactorySecretCrypto::new(Some(key))
    }

    #[test]
    fn normalizes_headers_like_installed_custom_provider_domain() {
        assert_eq!(
            normalize_headers(json!([
                {"name":"Authorization","value":"x","secret":false,"ignored":true},
                {"name":"X-Secret","value":"y"},
                {"name":"bad","value":7},
                3
            ])),
            json!([
                {"name":"Authorization","value":"x","secret":false},
                {"name":"X-Secret","value":"y","secret":true}
            ])
        );
    }

    #[test]
    fn primary_and_keyless_secret_paths_match_factory_storage_values() {
        let keyed = fixture_crypto();
        let text_envelope = keyed
            .key
            .as_ref()
            .expect("keyed fixture")
            .encrypt("unsized text")
            .expect("serialize unsized text");
        assert_eq!(
            keyed
                .decrypt(&text_envelope)
                .expect("decrypt unsized text")
                .value,
            json!("unsized text")
        );
        let numeric_fallback =
            migrate_value(&keyed, "12345", true).expect("reencrypt raw numeric API key");
        assert!(numeric_fallback.0);
        let numeric_envelope = numeric_fallback.1.expect("encrypted numeric fallback");
        assert_eq!(
            keyed
                .decrypt(&numeric_envelope)
                .expect("decrypt numeric fallback")
                .value,
            Value::String("12345".to_owned())
        );

        let raw_headers = r#"[{"name":"Authorization","value":"secret","extra":true}]"#;
        let headers = migrate_value(&keyed, raw_headers, false)
            .expect("reencrypt legacy headers")
            .1
            .expect("encrypted normalized headers");
        assert_eq!(
            keyed.decrypt(&headers).expect("decrypt headers").value,
            json!([{"name":"Authorization","value":"secret","secret":true}])
        );

        let malformed = "mastra:factory-secret:v1:bm90IGFuIGVudmVsb3Bl";
        assert!(matches!(
            keyed.decrypt(malformed),
            Err(FactorySecretError::Read(ReadError::InvalidEnvelope))
        ));
        let v1 = keyed
            .encrypt(&json!("wrapped"))
            .expect("encrypt primary value");
        let read_v1 = keyed.decrypt(&v1).expect("decrypt primary envelope");
        assert!(!read_v1.needs_reencryption);
        assert_eq!(read_v1.value, json!("wrapped"));

        let keyless = FactorySecretCrypto::new(None);
        let quoted = keyless
            .encrypt(&json!("literal"))
            .expect("plaintext JSON stringify");
        assert_eq!(quoted, r#""literal""#);
        let read_quoted = keyless.decrypt(&quoted).expect("read JSON string");
        assert!(!read_quoted.needs_reencryption);
        assert_eq!(read_quoted.value, json!("literal"));
        let read_raw = keyless.decrypt("literal").expect("read raw plaintext");
        assert!(read_raw.needs_reencryption);
        assert_eq!(read_raw.value, json!("literal"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires a dedicated disposable PostgreSQL database"]
    async fn pg_schemas_commit_and_org_rows_survive_corrupt_user_retry() {
        use sqlx::postgres::PgPoolOptions;

        const DATABASE: &str =
            "postgres://factory:factory@127.0.0.1:54339/scarlett_custom_provider_readiness";
        assert_eq!(
            std::env::var("SCARLETT_CUSTOM_PROVIDER_READINESS_DB").as_deref(),
            Ok(DATABASE)
        );
        let pool = PgPoolOptions::new()
            .max_connections(6)
            .connect(DATABASE)
            .await
            .expect("connect dedicated test database");
        sqlx::query("DROP TABLE IF EXISTS user_custom_providers")
            .execute(&pool)
            .await
            .expect("clear dedicated test table");
        sqlx::query("DROP TABLE IF EXISTS custom_providers")
            .execute(&pool)
            .await
            .expect("clear dedicated test table");
        let mut schema_tx = pool.begin().await.expect("begin cold DDL");
        ensure_schemas(&mut schema_tx)
            .await
            .expect("create cold schemas");
        schema_tx.commit().await.expect("commit cold schemas");
        sqlx::query("DROP TABLE user_custom_providers")
            .execute(&pool)
            .await
            .expect("prepare seeded schema fixture");
        sqlx::query("DROP TABLE custom_providers")
            .execute(&pool)
            .await
            .expect("prepare seeded schema fixture");
        sqlx::query(
            "CREATE TABLE custom_providers (
                id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL,
                provider_id text NOT NULL, name text NOT NULL, url text NOT NULL,
                api_key text, models jsonb NOT NULL, created_at timestamptz NOT NULL,
                updated_at timestamptz NOT NULL
            )",
        )
        .execute(&pool)
        .await
        .expect("create legacy org schema");
        sqlx::query(
            "CREATE TABLE user_custom_providers (
                id uuid PRIMARY KEY, org_id text NOT NULL, user_id text NOT NULL,
                created_by text NOT NULL, provider_id text NOT NULL, name text NOT NULL,
                url text NOT NULL, api_key text, models jsonb NOT NULL,
                created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
            )",
        )
        .execute(&pool)
        .await
        .expect("create legacy user schema");
        let mut schema_tx = pool.begin().await.expect("begin legacy DDL");
        ensure_schemas(&mut schema_tx)
            .await
            .expect("evolve legacy schemas");
        schema_tx.commit().await.expect("commit legacy DDL");
        let crypto = std::sync::Arc::new(fixture_crypto());
        let wrapped_v1 = std::fs::read_to_string(
            std::env::var_os("SCARLETT_CUSTOM_PROVIDER_READINESS_V1_FIXTURE")
                .expect("source-generated v1 fixture path"),
        )
        .expect("read source-generated v1 fixture")
        .trim()
        .to_owned();
        let org_id: String = sqlx::query_scalar(
            "INSERT INTO custom_providers
             (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at)
             VALUES ('00000000-0000-4000-8000-000000000010', 'readiness-test', 'fixture', 'org', 'org', 'http://localhost',
                     'org-key', '[{\"name\":\"X-Test\",\"value\":\"v\",\"extra\":1}]',
                     '[]', now(), now()) RETURNING id::text",
        )
        .fetch_one(&pool)
        .await
        .expect("insert raw legacy org row");
        let numeric_id: String = sqlx::query_scalar(
            "INSERT INTO custom_providers
             (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at)
             VALUES ('00000000-0000-4000-8000-000000000011', 'readiness-test', 'fixture', 'numeric', 'numeric', 'http://localhost',
                     '12345', NULL, '[]', now(), now()) RETURNING id::text",
        )
        .fetch_one(&pool)
        .await
        .expect("insert raw numeric legacy key");
        let wrapped_id: String = sqlx::query_scalar(
            "INSERT INTO custom_providers
             (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at)
             VALUES ('00000000-0000-4000-8000-000000000012', 'readiness-test', 'fixture', 'wrapped', 'wrapped', 'http://localhost',
                     $1, NULL, '[]', now(), now()) RETURNING id::text",
        )
        .bind(&wrapped_v1)
        .fetch_one(&pool)
        .await
        .expect("insert source-generated primary v1 value");
        let user_id: String = sqlx::query_scalar(
            "INSERT INTO user_custom_providers
             (id, org_id, user_id, created_by, provider_id, name, url, api_key, models, created_at, updated_at)
             VALUES ('00000000-0000-4000-8000-000000000003', 'readiness-test', 'fixture-user', 'fixture', 'user', 'user',
                     'http://localhost', 'mastra:factory-secret:v1:bm90IGFuIGVudmVsb3Bl', '[]', now(), now()) RETURNING id::text",
        )
        .fetch_one(&pool)
        .await
        .expect("insert corrupt user row");

        let user_valid_id: String = sqlx::query_scalar(
            "INSERT INTO user_custom_providers
             (id, org_id, user_id, created_by, provider_id, name, url, api_key, models, created_at, updated_at)
             VALUES ('00000000-0000-4000-8000-000000000001', 'readiness-test', 'fixture-user', 'fixture',
                     'user-valid', 'user-valid', 'http://localhost', 'sibling-key',
                     '[]', now(), now()) RETURNING id::text",
        )
        .fetch_one(&pool)
        .await
        .expect("insert valid same-collection sibling");

        let user_second_id: String = sqlx::query_scalar(
            "INSERT INTO user_custom_providers
             (id, org_id, user_id, created_by, provider_id, name, url, api_key, models, created_at, updated_at)
             VALUES ('00000000-0000-4000-8000-000000000002', 'readiness-test', 'fixture-user', 'fixture',
                     'user-second', 'user-second', 'http://localhost', '\"second-key\"',
                     '[]', now(), now()) RETURNING id::text",
        )
        .fetch_one(&pool)
        .await
        .expect("insert second valid user sibling");
        sqlx::query("DROP FUNCTION IF EXISTS readiness_sibling_gate() CASCADE")
            .execute(&pool)
            .await
            .expect("clear stale row-update gate");

        sqlx::query(
            "CREATE FUNCTION readiness_sibling_gate() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN
               IF NEW.id = '00000000-0000-4000-8000-000000000001'::uuid THEN
                 PERFORM pg_advisory_xact_lock(813, 47);
               END IF;
               RETURN NEW;
             END $$",
        )
        .execute(&pool)
        .await
        .expect("create deterministic row-update gate");
        sqlx::query(
            "CREATE TRIGGER readiness_sibling_gate BEFORE UPDATE OF api_key
             ON user_custom_providers FOR EACH ROW EXECUTE FUNCTION readiness_sibling_gate()",
        )
        .execute(&pool)
        .await
        .expect("install deterministic row-update gate");
        let mut gate_connection = pool.acquire().await.expect("acquire gate connection");
        sqlx::query("SELECT pg_advisory_lock(813, 47)")
            .execute(&mut *gate_connection)
            .await
            .expect("hold sibling update gate");
        let migration_pool = PgPoolOptions::new()
            .max_connections(2)
            .connect(DATABASE)
            .await
            .expect("connect two-slot migration pool");
        let owner = std::sync::Arc::new(ReadinessOwner::default());
        let pool_for_init = migration_pool.clone();
        let owner_for_init = std::sync::Arc::clone(&owner);
        let crypto_for_init = std::sync::Arc::clone(&crypto);
        let init_task =
            tokio::spawn(
                async move { init(&owner_for_init, &pool_for_init, crypto_for_init).await },
            );
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS (
                        SELECT 1 FROM pg_stat_activity
                        WHERE datname = current_database()
                          AND wait_event_type = 'Lock'
                          AND query LIKE 'UPDATE user_custom_providers SET api_key = CASE%'
                    )",
                )
                .fetch_one(&pool)
                .await
                .expect("inspect sibling gate wait");
                if waiting {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("observe valid sibling blocked at database gate");
        let error = tokio::time::timeout(std::time::Duration::from_secs(10), init_task)
            .await
            .expect("readiness error before sibling gate release")
            .expect("readiness task")
            .expect_err("corrupt peer fails init");
        assert!(matches!(
            error,
            InitError::Secret(FactorySecretError::Read(ReadError::InvalidEnvelope))
        ));
        let migrated: (String, String) =
            sqlx::query_as("SELECT api_key, headers FROM custom_providers WHERE id = $1::uuid")
                .bind(&org_id)
                .fetch_one(&pool)
                .await
                .expect("read committed org migration");
        let migrated_key = crypto
            .decrypt(&migrated.0)
            .expect("decrypt migrated org key");
        assert!(!migrated_key.needs_reencryption);
        assert_eq!(migrated_key.value, json!("org-key"));
        let migrated_headers = crypto
            .decrypt(&migrated.1)
            .expect("decrypt migrated headers");
        assert_eq!(
            migrated_headers.value,
            json!([{"name":"X-Test","value":"v","secret":true}])
        );
        let numeric_key: String =
            sqlx::query_scalar("SELECT api_key FROM custom_providers WHERE id = $1::uuid")
                .bind(&numeric_id)
                .fetch_one(&pool)
                .await
                .expect("read numeric legacy key");
        assert_eq!(
            crypto
                .decrypt(&numeric_key)
                .expect("decrypt numeric key")
                .value,
            json!("12345")
        );
        let stored_wrapped: String =
            sqlx::query_scalar("SELECT api_key FROM custom_providers WHERE id = $1::uuid")
                .bind(&wrapped_id)
                .fetch_one(&pool)
                .await
                .expect("read primary v1 key");
        assert_eq!(stored_wrapped, wrapped_v1);
        assert!(
            !crypto
                .decrypt(&stored_wrapped)
                .expect("decrypt source-generated primary value")
                .needs_reencryption
        );
        let sibling_key: String =
            sqlx::query_scalar("SELECT api_key FROM user_custom_providers WHERE id = $1::uuid")
                .bind(&user_valid_id)
                .fetch_one(&pool)
                .await
                .expect("read gated sibling");
        assert_eq!(sibling_key, "sibling-key");
        let second_key: String =
            sqlx::query_scalar("SELECT api_key FROM user_custom_providers WHERE id = $1::uuid")
                .bind(&user_second_id)
                .fetch_one(&pool)
                .await
                .expect("read completed second sibling");
        assert_eq!(
            crypto
                .decrypt(&second_key)
                .expect("decrypt sibling envelope")
                .value,
            json!("second-key")
        );
        let released: bool = sqlx::query_scalar("SELECT pg_advisory_unlock(813, 47)")
            .fetch_one(&mut *gate_connection)
            .await
            .expect("release sibling update gate");
        assert!(released, "gate connection owned the session lock");
        owner.drain().await.expect("drain collection drivers");
        let sibling_key: String =
            sqlx::query_scalar("SELECT api_key FROM user_custom_providers WHERE id = $1::uuid")
                .bind(&user_valid_id)
                .fetch_one(&pool)
                .await
                .expect("read completed sibling");
        assert_eq!(
            crypto
                .decrypt(&sibling_key)
                .expect("decrypt sibling envelope")
                .value,
            json!("sibling-key")
        );
        sqlx::query("UPDATE user_custom_providers SET api_key = 'user-key' WHERE id = $1::uuid")
            .bind(&user_id)
            .execute(&pool)
            .await
            .expect("repair synthetic corrupt fixture");
        init(&owner, &migration_pool, std::sync::Arc::clone(&crypto))
            .await
            .expect("retry after failed init");
        let key: String =
            sqlx::query_scalar("SELECT api_key FROM user_custom_providers WHERE id = $1::uuid")
                .bind(&user_id)
                .fetch_one(&pool)
                .await
                .expect("read migrated user key");
        assert_eq!(
            crypto
                .decrypt(&key)
                .expect("decrypt migrated user key")
                .value,
            json!("user-key")
        );
        sqlx::query("DELETE FROM custom_providers WHERE id = $1::uuid")
            .bind(org_id)
            .execute(&pool)
            .await
            .expect("remove org fixture");
        for id in [&numeric_id, &wrapped_id] {
            sqlx::query("DELETE FROM custom_providers WHERE id = $1::uuid")
                .bind(id)
                .execute(&pool)
                .await
                .expect("remove additional org fixture");
        }
        sqlx::query("DELETE FROM user_custom_providers WHERE id = $1::uuid")
            .bind(user_id)
            .execute(&pool)
            .await
            .expect("remove user fixture");
        sqlx::query("DELETE FROM user_custom_providers WHERE id = $1::uuid")
            .bind(user_valid_id)
            .execute(&pool)
            .await
            .expect("remove sibling fixture");
        sqlx::query("DELETE FROM user_custom_providers WHERE id = $1::uuid")
            .bind(user_second_id)
            .execute(&pool)
            .await
            .expect("remove second sibling fixture");
    }
}
