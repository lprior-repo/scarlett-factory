use serde_json::{Value, json};

use super::{
    SandboxEnvKey,
    sandbox_env_input::secret_read::{self, ReadError},
};
use futures_util::StreamExt;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use thiserror::Error;

pub const ORG_TABLE: &str = "custom_providers";
pub const USER_TABLE: &str = "user_custom_providers";

#[derive(Debug, Clone, PartialEq)]
pub struct Decoded<T> {
    pub value: T,
    pub needs_reencryption: bool,
}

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
}

#[derive(Clone)]
pub struct FactorySecretCrypto {
    key: SandboxEnvKey,
}

impl FactorySecretCrypto {
    pub fn new(key: SandboxEnvKey) -> Self {
        Self { key }
    }
}

impl SecretCrypto for FactorySecretCrypto {
    type Error = FactorySecretError;

    fn decrypt(&self, stored: &str) -> Result<Decoded<Value>, Self::Error> {
        let decoded = secret_read::read_secret(&self.key, Value::String(stored.to_owned()))
            .map_err(FactorySecretError::Read)?;
        Ok(Decoded {
            value: decoded.value,
            needs_reencryption: decoded.needs_reencryption,
        })
    }

    fn encrypt(&self, value: &Value) -> Result<String, Self::Error> {
        self.key
            .encrypt(value)
            .map_err(|_| FactorySecretError::Encrypt)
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

async fn ensure_schemas(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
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

pub(crate) async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('factory:custom-providers:schema'))")
        .execute(&mut *transaction)
        .await?;
    ensure_schemas(&mut transaction).await?;
    transaction.commit().await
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
            if let Err(error) = driver.await
                && failure.is_none()
            {
                failure = Some(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

pub async fn migrate_secrets<C>(
    owner: &ReadinessOwner,
    pool: &PgPool,
    crypto: std::sync::Arc<C>,
) -> Result<(), InitError<C::Error>>
where
    C: SecretCrypto + Send + Sync + 'static,
    C::Error: Send + 'static,
{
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
    let mut index = 0;
    while index < drivers.len() {
        if drivers[index].is_finished() {
            if let Err(error) = drivers.swap_remove(index).await {
                tracing::error!(%error, "Provider migration task failed to join");
            }
        } else {
            index += 1;
        }
    }
    let driver = scarlett_runtime::background::spawn(migrate_collection(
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
    if let Some(error) = error
        && let Some(sender) = response.take()
    {
        match sender.send(Err(error)) {
            Ok(()) => {}
            Err(Err(_failure)) => {}
            Err(Ok(())) => {}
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
        FactorySecretCrypto::new(key)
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
    fn primary_secret_paths_match_factory_storage_values() {
        let keyed = fixture_crypto();
        let text_envelope = keyed
            .key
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

        let malformed = "scarlett:factory-secret:v1:bm90IGFuIGVudmVsb3Bl";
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
    }
}
