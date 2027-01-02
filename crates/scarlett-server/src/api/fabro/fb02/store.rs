use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::http::{HeaderMap, header};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};

use crate::units::SandboxEnvKey;
use crate::units::factory_project_patch::NewProject;
use crate::units::factory_projects;

pub(super) const ORG: &str = "local";
pub(super) const PROJECT: &str = "local";
const SESSION: &str = "default";
const TOKEN_ENV: &str = "SCARLETT_INSTALL_TOKEN";

#[derive(Clone)]
pub(super) struct InstallState {
    pub pool: PgPool,
    pub key: SandboxEnvKey,
    pub client: rig_reqwest::reqwest::Client,
    pub token: Arc<str>,
    pub upstreams: Arc<Upstreams>,
    pub local_root: Arc<str>,
}

fn local_root() -> String {
    crate::launch_environment::var("SCARLETT_INSTALL_STORAGE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("objects")
        .display()
        .to_string()
}

#[derive(Clone, Debug)]
pub(super) struct Upstreams {
    pub github: String,
    pub daytona: String,
    pub s3_endpoint: Option<String>,
    pub providers: Map<String, Value>,
}

impl Upstreams {
    pub fn from_environment() -> Self {
        let providers = [
            "anthropic",
            "openai",
            "gemini",
            "deepseek",
            "groq",
            "openrouter",
            "moonshot",
            "xai",
            "mistral",
            "together",
            "fireworks",
            "cerebras",
        ]
        .into_iter()
        .filter_map(|name| {
            let key = format!("SCARLETT_INSTALL_{}_BASE_URL", name.to_ascii_uppercase());
            crate::launch_environment::var(&key).map(|url| (name.to_owned(), Value::String(url)))
        })
        .collect();
        Self {
            github: crate::launch_environment::var("SCARLETT_INSTALL_GITHUB_API_BASE_URL")
                .unwrap_or_else(|| "https://api.github.com".to_owned()),
            daytona: crate::launch_environment::var("SCARLETT_INSTALL_DAYTONA_API_BASE_URL")
                .unwrap_or_else(|| "https://app.daytona.io/api".to_owned()),
            s3_endpoint: crate::launch_environment::var("SCARLETT_INSTALL_S3_ENDPOINT"),
            providers,
        }
    }

    pub fn provider(&self, name: &str) -> Option<&str> {
        self.providers.get(name).and_then(Value::as_str)
    }
}

impl InstallState {
    pub fn new(pool: PgPool, key: SandboxEnvKey, client: rig_reqwest::reqwest::Client) -> Self {
        let token = crate::launch_environment::var(TOKEN_ENV).unwrap_or_else(new_token);
        Self {
            pool,
            key,
            client,
            token: Arc::from(token),
            upstreams: Arc::new(Upstreams::from_environment()),
            local_root: Arc::from(local_root()),
        }
    }

    pub fn with_local_root(mut self, root: &str) -> Self {
        self.local_root = Arc::from(root);
        self
    }

    pub fn for_test(
        pool: PgPool,
        key: SandboxEnvKey,
        client: rig_reqwest::reqwest::Client,
        token: &str,
    ) -> Self {
        Self {
            pool,
            key,
            client,
            token: Arc::from(token),
            upstreams: Arc::new(Upstreams::from_environment()),
            local_root: Arc::from(local_root()),
        }
    }

    pub fn with_provider_base_url(mut self, provider: &str, base_url: &str) -> Self {
        Arc::make_mut(&mut self.upstreams)
            .providers
            .insert(provider.to_owned(), Value::String(base_url.to_owned()));
        self
    }

    pub fn with_github_api_base_url(mut self, base_url: &str) -> Self {
        Arc::make_mut(&mut self.upstreams).github = base_url.to_owned();
        self
    }

    pub fn with_daytona_api_base_url(mut self, base_url: &str) -> Self {
        Arc::make_mut(&mut self.upstreams).daytona = base_url.to_owned();
        self
    }

    pub fn with_s3_endpoint(mut self, endpoint: &str) -> Self {
        Arc::make_mut(&mut self.upstreams).s3_endpoint = Some(endpoint.to_owned());
        self
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn bootstrap_url(&self) -> String {
        format!("/install?token={}", self.token)
    }
}

pub(super) async fn closed(pool: &PgPool) -> Result<bool, StoreError> {
    let finished: Option<bool> = sqlx::query_scalar(
        "SELECT finished_at IS NOT NULL FROM public.scarlett_install_session
         WHERE org_id = $1 AND project_id = $2 AND id = $3",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .fetch_optional(pool)
    .await?;
    Ok(finished.unwrap_or(false))
}

#[derive(Debug, thiserror::Error)]
pub(super) enum StoreError {
    #[error("database error")]
    Database(#[from] sqlx::Error),
    #[error("secret encryption failed")]
    Encryption,
    #[error("secret decryption failed")]
    Decryption,
    #[error("install session is finished")]
    Finished,
    #[error("{0}")]
    Invalid(String),
}

#[derive(Debug)]
pub(super) struct Session {
    pub state: Value,
    pub secrets: Value,
    pub pending: Option<PendingApp>,
    pub finished: bool,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub(super) struct PendingApp {
    pub state_hash: String,
    pub owner: Value,
    pub app_name: String,
    pub allowed_username: String,
    pub expires_at: u64,
    #[serde(skip)]
    pub state: String,
}

pub(super) fn new_token() -> String {
    let first = uuid::Uuid::new_v4();
    let second = uuid::Uuid::new_v4();
    let bytes: Vec<u8> = first
        .as_bytes()
        .iter()
        .chain(second.as_bytes())
        .copied()
        .collect();
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) fn token_hash(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

pub(super) fn authorized(state: &InstallState, headers: &HeaderMap, query: Option<&str>) -> bool {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let custom = headers
        .get("x-install-token")
        .and_then(|value| value.to_str().ok());
    [bearer, query, custom]
        .into_iter()
        .flatten()
        .any(|candidate| token_hash(candidate) == token_hash(&state.token))
}

pub(super) async fn load(
    pool: &PgPool,
    key: &SandboxEnvKey,
) -> Result<Option<Session>, StoreError> {
    let row = sqlx::query_as::<_, (Value, Option<String>, Option<Value>, bool)>(
        "SELECT state, secrets, pending_github_app, finished_at IS NOT NULL
         FROM public.scarlett_install_session
         WHERE org_id = $1 AND project_id = $2 AND id = $3",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .fetch_optional(pool)
    .await?;
    row.map(|(state, secrets, pending, finished)| {
        let secrets = match secrets {
            Some(secrets) => key.decrypt(&secrets).map_err(|_| StoreError::Decryption)?,
            None => json!({}),
        };
        let pending = pending
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| StoreError::Decryption)?;
        Ok(Session {
            state,
            secrets,
            pending,
            finished,
        })
    })
    .transpose()
}

pub(super) async fn ensure(pool: &PgPool, state: &InstallState) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO public.scarlett_install_session (org_id, project_id, id, token_hash)
         VALUES ($1, $2, $3, $4) ON CONFLICT (org_id, project_id, id) DO NOTHING",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .bind(token_hash(&state.token))
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) async fn mutate(
    pool: &PgPool,
    key: &SandboxEnvKey,
    change: impl FnOnce(&mut Value, &mut Value) -> Result<(), String>,
) -> Result<bool, StoreError> {
    let mut transaction = pool.begin().await?;
    let row = sqlx::query_as::<_, (Value, Option<String>, bool, bool)>(
        "SELECT state, secrets, finished_at IS NOT NULL, finish_started_at IS NOT NULL
         FROM public.scarlett_install_session
         WHERE org_id = $1 AND project_id = $2 AND id = $3 FOR UPDATE",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some((mut state_value, secrets, finished, finishing)) = row else {
        transaction.rollback().await?;
        return Ok(false);
    };
    if finished || finishing {
        transaction.rollback().await?;
        return Ok(false);
    }
    let mut secrets = match secrets {
        Some(secrets) => key.decrypt(&secrets).map_err(|_| StoreError::Decryption)?,
        None => json!({}),
    };
    if let Err(error) = change(&mut state_value, &mut secrets) {
        transaction.rollback().await?;
        return Err(StoreError::Invalid(error));
    }
    let encrypted = key.encrypt(&secrets).map_err(|_| StoreError::Encryption)?;
    sqlx::query(
        "UPDATE public.scarlett_install_session
         SET state = $4, secrets = $5, updated_at = now()
         WHERE org_id = $1 AND project_id = $2 AND id = $3",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .bind(state_value)
    .bind(encrypted)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(true)
}

pub(super) async fn save_pending(pool: &PgPool, pending: &PendingApp) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE public.scarlett_install_session SET pending_github_app = $4, updated_at = now()
         WHERE org_id = $1 AND project_id = $2 AND id = $3 AND finished_at IS NULL
           AND finish_started_at IS NULL",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .bind(serde_json::to_value(pending).map_err(|_| StoreError::Encryption)?)
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) async fn complete_app(
    pool: &PgPool,
    key: &SandboxEnvKey,
    expected_hash: &str,
    state_value: Value,
    secrets: &Value,
) -> Result<bool, StoreError> {
    let encrypted = key.encrypt(secrets).map_err(|_| StoreError::Encryption)?;
    let result = sqlx::query(
        "UPDATE public.scarlett_install_session
         SET state = $4, secrets = $5, pending_github_app = NULL, updated_at = now()
         WHERE org_id = $1 AND project_id = $2 AND id = $3 AND finished_at IS NULL
           AND pending_github_app->>'state_hash' = $6 AND finish_started_at IS NULL",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .bind(state_value)
    .bind(encrypted)
    .bind(expected_hash)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub(super) async fn begin_finish(
    pool: &PgPool,
    key: &SandboxEnvKey,
) -> Result<Option<Session>, StoreError> {
    let mut transaction = pool.begin().await?;
    let row = sqlx::query_as::<_, (Value, Option<String>, Option<Value>, bool, bool)>(
        "SELECT state, secrets, pending_github_app, finished_at IS NOT NULL,
                finish_started_at IS NOT NULL
         FROM public.scarlett_install_session
         WHERE org_id = $1 AND project_id = $2 AND id = $3 FOR UPDATE",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some((state, secrets, pending, finished, started)) = row else {
        transaction.rollback().await?;
        return Ok(None);
    };
    if finished || started {
        transaction.rollback().await?;
        return Ok(None);
    }
    sqlx::query(
        "UPDATE public.scarlett_install_session SET finish_started_at = now()
         WHERE org_id = $1 AND project_id = $2 AND id = $3",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(Some(Session {
        state,
        secrets: match secrets {
            Some(secrets) => key.decrypt(&secrets).map_err(|_| StoreError::Decryption)?,
            None => json!({}),
        },
        pending: pending
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| StoreError::Decryption)?,
        finished,
    }))
}

pub(super) async fn clear_finish(pool: &PgPool) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE public.scarlett_install_session SET finish_started_at = NULL
         WHERE org_id = $1 AND project_id = $2 AND id = $3 AND finished_at IS NULL",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) async fn finish(
    pool: &PgPool,
    key: &SandboxEnvKey,
    state_value: Value,
    secrets: &Value,
) -> Result<(), StoreError> {
    let provider = state_value
        .get("sandbox")
        .and_then(|sandbox| sandbox.get("provider"))
        .and_then(Value::as_str)
        .ok_or_else(|| StoreError::Invalid("sandbox provider is required".to_owned()))?
        .to_owned();
    let mut transaction = pool.begin().await?;
    finish_in(&mut transaction, key, state_value, secrets, &provider).await?;
    transaction.commit().await?;
    Ok(())
}

async fn finish_in(
    transaction: &mut Transaction<'_, Postgres>,
    key: &SandboxEnvKey,
    state_value: Value,
    secrets: &Value,
    provider: &str,
) -> Result<(), StoreError> {
    let encrypted = key.encrypt(secrets).map_err(|_| StoreError::Encryption)?;
    let projects = sqlx::query_scalar::<_, String>(
        "SELECT id::text FROM factory_projects WHERE org_id = $1 ORDER BY created_at, id FOR UPDATE",
    )
    .bind(ORG)
    .fetch_all(&mut **transaction)
    .await?;
    if projects.is_empty() {
        factory_projects::create_in(
            &mut **transaction,
            ORG,
            ORG,
            NewProject {
                name: "Default",
                description: None,
                default_model_id: None,
                model_scope: "hybrid",
            },
            provider,
        )
        .await?;
    } else {
        for project_id in projects {
            factory_projects::seed_project_default(&mut **transaction, ORG, &project_id, provider)
                .await?;
        }
    }
    sqlx::query(
        "UPDATE public.scarlett_install_session
         SET state = $4, secrets = $5, pending_github_app = NULL,
             finished_at = now(), finish_started_at = NULL, updated_at = now()
         WHERE org_id = $1 AND project_id = $2 AND id = $3 AND finished_at IS NULL",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .bind(state_value)
    .bind(encrypted)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

pub(super) fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs()
}

pub(super) fn object_mut(value: &mut Value) -> Option<&mut Map<String, Value>> {
    if !value.is_object() {
        *value = json!({});
    }
    value.as_object_mut()
}
