use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::http::{HeaderMap, header};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::rand::{SecureRandom, SystemRandom};
use scarlett_runtime::api_vault::{SecretType, VaultError, VaultScope, VaultStore};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::units::SandboxEnvKey;
use crate::units::factory_project_patch::NewProject;
use crate::units::factory_projects;
use crate::units::parity::principal::tokens_equal;

pub(super) const ORG: &str = "local";
pub(super) const PROJECT: &str = "local";
const SESSION: &str = "default";
const TOKEN_ENV: &str = "SCARLETT_INSTALL_TOKEN";
const INSTALL_LOCK: i64 = 0x6662_3032_696e_7374;

#[derive(Clone)]
pub(super) struct InstallState {
    pub pool: PgPool,
    pub key: SandboxEnvKey,
    pub client: rig_reqwest::reqwest::Client,
    pub token: Arc<str>,
    pub config_key: Arc<str>,
    pub upstreams: Arc<Upstreams>,
    pub local_root: Arc<str>,
    pub install_allowed: bool,
}

fn local_root() -> String {
    let configured = ["SCARLETT_INSTALL_STORAGE_DIR", "SCARLETT_ARTIFACT_STORE"]
        .into_iter()
        .filter_map(crate::launch_environment::var)
        .map(|root| root.trim().to_owned())
        .find(|root| !root.is_empty());
    if let Some(root) = configured {
        return std::path::PathBuf::from(root).display().to_string();
    }
    crate::catalog_environment::app_data_dir()
        .map(|dir| dir.join("artifacts"))
        .unwrap_or_else(|| std::path::PathBuf::from("artifacts"))
        .display()
        .to_string()
}

fn operator_token(value: Option<String>) -> Option<String> {
    value
        .map(|token| token.trim().to_owned())
        .filter(|token| !token.is_empty())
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
        let token = operator_token(crate::launch_environment::var(TOKEN_ENV))
            .unwrap_or_else(|| generated_token().clone());
        Self {
            pool,
            key,
            client,
            token: Arc::from(token),
            config_key: Arc::from(
                crate::launch_environment::var("FACTORY_CREDENTIAL_ENCRYPTION_KEY")
                    .unwrap_or_default(),
            ),
            upstreams: Arc::new(Upstreams::from_environment()),
            local_root: Arc::from(local_root()),
            install_allowed: crate::install_runtime::install_allowed(),
        }
    }

    pub fn with_install_allowed(mut self, allowed: bool) -> Self {
        self.install_allowed = allowed;
        self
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
            config_key: Arc::from("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE="),
            upstreams: Arc::new(Upstreams::from_environment()),
            local_root: Arc::from(local_root()),
            install_allowed: true,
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

    pub fn vault(&self) -> Result<VaultStore, StoreError> {
        VaultStore::from_config_key(self.pool.clone(), &self.config_key).map_err(StoreError::from)
    }

    pub fn bootstrap_url(&self) -> String {
        format!("/install?token={}", self.token)
    }
}

pub(super) fn generated_bootstrap_url() -> Option<String> {
    if operator_token(crate::launch_environment::var(TOKEN_ENV)).is_some() {
        return None;
    }
    Some(format!("/install?token={}", generated_token()))
}

#[cfg(test)]
mod token_tests {
    use super::operator_token;

    #[test]
    fn blank_operator_token_falls_back_to_generated_token() {
        assert_eq!(operator_token(None), None);
        assert_eq!(operator_token(Some(String::new())), None);
        assert_eq!(operator_token(Some("   ".to_owned())), None);
        assert_eq!(
            operator_token(Some("  operator-token  ".to_owned())),
            Some("operator-token".to_owned())
        );
    }
}

pub(crate) async fn existing_deployment(pool: &PgPool) -> Result<bool, StoreError> {
    let mut connection = pool.acquire().await?;
    deployment_present(&mut connection).await
}

async fn deployment_present(connection: &mut sqlx::PgConnection) -> Result<bool, StoreError> {
    for table in [
        "factory_projects",
        "user_default_models",
        "user_custom_providers",
        "model_provider_credentials",
        "source_control_installations",
        "fabro_auth_sessions",
        "scarlett_api_secrets",
    ] {
        let relation: Option<String> = sqlx::query_scalar("SELECT to_regclass($1)")
            .bind(format!("public.{table}"))
            .fetch_one(&mut *connection)
            .await?;
        if relation.is_none() {
            continue;
        }
        let rows: bool =
            sqlx::query_scalar(&format!("SELECT EXISTS (SELECT 1 FROM public.{table})"))
                .fetch_one(&mut *connection)
                .await?;
        if rows {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) async fn closed(state: &InstallState) -> Result<bool, StoreError> {
    if !state.install_allowed {
        return Ok(true);
    }
    let finished: Option<bool> = sqlx::query_scalar(
        "SELECT finished_at IS NOT NULL FROM public.scarlett_install_session
         WHERE org_id = $1 AND project_id = $2 AND id = $3",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .fetch_optional(&state.pool)
    .await?;
    if finished.is_some() {
        return Ok(finished.unwrap_or(false));
    }
    existing_deployment(&state.pool).await
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum StoreError {
    #[error("database error")]
    Database(#[from] sqlx::Error),
    #[error("secret encryption failed")]
    Encryption,
    #[error("secret decryption failed")]
    Decryption,
    #[error("install session is finished")]
    Finished,
    #[error("install wizard is closed")]
    Closed,
    #[error("invalid install token")]
    Unauthorized,
    #[error("install step '{0}' is incomplete")]
    MissingStep(String),
    #[error("{0}")]
    BadRequest(String),
    #[error("install backend is not supported: {0}")]
    Unsupported(String),
    #[error("secure random generation failed")]
    Random,
    #[error("install vault failed")]
    Vault(#[from] VaultError),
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

static GENERATED_TOKEN: LazyLock<String> = LazyLock::new(new_token);

fn generated_token() -> &'static String {
    &GENERATED_TOKEN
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

pub(super) fn authorized_token<'a>(
    state: &InstallState,
    headers: &'a HeaderMap,
    query: Option<&'a str>,
) -> Option<&'a str> {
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
        .find(|candidate| tokens_equal(candidate, &state.token))
}

pub(super) fn authorized(state: &InstallState, headers: &HeaderMap, query: Option<&str>) -> bool {
    authorized_token(state, headers, query).is_some()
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

pub(super) async fn ensure(state: &InstallState) -> Result<(), StoreError> {
    if !state.install_allowed {
        return Err(StoreError::Closed);
    }
    let mut transaction = state.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(INSTALL_LOCK)
        .execute(&mut *transaction)
        .await?;
    if deployment_present(&mut *transaction).await? {
        transaction.rollback().await?;
        return Err(StoreError::Closed);
    }
    let finished = sqlx::query_scalar::<_, bool>(
        "SELECT finished_at IS NOT NULL FROM public.scarlett_install_session
         WHERE org_id = $1 AND project_id = $2 AND id = $3 FOR UPDATE",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .fetch_optional(&mut *transaction)
    .await?;
    if finished != Some(false) && finished.is_some() {
        transaction.rollback().await?;
        return Err(StoreError::Closed);
    }
    sqlx::query(
        "INSERT INTO public.scarlett_install_session (org_id, project_id, id, token_hash)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (org_id, project_id, id) DO UPDATE SET token_hash = EXCLUDED.token_hash
         WHERE public.scarlett_install_session.finished_at IS NULL
           AND public.scarlett_install_session.finish_started_at IS NULL",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .bind(token_hash(&state.token))
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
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

pub(super) enum CompleteApp {
    Completed,
    Invalid,
    Expired,
}

pub(super) async fn complete_app(
    pool: &PgPool,
    key: &SandboxEnvKey,
    expected_hash: &str,
    selection: &Value,
    github_secrets: &Value,
) -> Result<CompleteApp, StoreError> {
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
    let Some((mut state_value, encrypted, pending, finished, finishing)) = row else {
        transaction.rollback().await?;
        return Ok(CompleteApp::Invalid);
    };
    if finished || finishing {
        transaction.rollback().await?;
        return Ok(CompleteApp::Invalid);
    }
    let Some(pending) = pending else {
        transaction.rollback().await?;
        return Ok(CompleteApp::Invalid);
    };
    let stored_hash = pending
        .get("state_hash")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !tokens_equal(stored_hash, expected_hash) {
        transaction.rollback().await?;
        return Ok(CompleteApp::Invalid);
    }
    if pending
        .get("expires_at")
        .and_then(Value::as_u64)
        .is_none_or(|expires| expires <= now_seconds())
    {
        transaction.rollback().await?;
        return Ok(CompleteApp::Expired);
    }
    let mut secrets = match encrypted {
        Some(secrets) => key.decrypt(&secrets).map_err(|_| StoreError::Decryption)?,
        None => json!({}),
    };
    object_mut(&mut state_value)
        .ok_or_else(|| StoreError::Invalid("install state is not an object".to_owned()))?
        .insert("github".to_owned(), selection.clone());
    object_mut(&mut secrets)
        .ok_or_else(|| StoreError::Invalid("install secrets are not an object".to_owned()))?
        .insert("github".to_owned(), github_secrets.clone());
    let encrypted = key.encrypt(&secrets).map_err(|_| StoreError::Encryption)?;
    sqlx::query(
        "UPDATE public.scarlett_install_session
         SET state = $4, secrets = $5, pending_github_app = NULL, updated_at = now()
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
    Ok(CompleteApp::Completed)
}

pub(super) struct FinishOutcome {
    pub restart_url: String,
    pub dev_token: Option<String>,
}

pub(super) async fn finish(
    state: &InstallState,
    candidate: &str,
) -> Result<FinishOutcome, StoreError> {
    let mut transaction = state.pool.begin().await?;
    let row = sqlx::query_as::<_, (Value, Option<String>, String, bool)>(
        "SELECT state, secrets, token_hash, finished_at IS NOT NULL
         FROM public.scarlett_install_session
         WHERE org_id = $1 AND project_id = $2 AND id = $3 FOR UPDATE",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some((state_value, encrypted, stored_hash, finished)) = row else {
        return Err(StoreError::Finished);
    };
    if finished {
        return Err(StoreError::Finished);
    }
    if !tokens_equal(&token_hash(candidate), &stored_hash)
        || !tokens_equal(&stored_hash, &token_hash(&state.token))
    {
        return Err(StoreError::Unauthorized);
    }
    let secrets = match encrypted {
        Some(secrets) => state
            .key
            .decrypt(&secrets)
            .map_err(|_| StoreError::Decryption)?,
        None => json!({}),
    };
    for step in ["server", "object_store", "sandbox", "llm", "github"] {
        if state_value.get(step).is_none_or(Value::is_null) {
            return Err(StoreError::MissingStep(step.to_owned()));
        }
    }
    if super::model::nul_secret(&secrets) {
        return Err(StoreError::BadRequest(
            "value contains a NUL character".to_owned(),
        ));
    }
    let provider = required_text(&state_value, "/sandbox/provider")?;
    if provider != "docker" {
        return Err(StoreError::Unsupported(format!(
            "sandbox provider {provider}"
        )));
    }
    if state_value
        .pointer("/sandbox/allow_local")
        .and_then(Value::as_bool)
        == Some(false)
    {
        return Err(StoreError::Unsupported(
            "docker sandboxes with allow_local=false".to_owned(),
        ));
    }
    let provider = required_text(&state_value, "/object_store/provider")?;
    if provider != "local" && provider != "s3" {
        return Err(StoreError::Unsupported(format!(
            "object store provider {provider}"
        )));
    }
    let runtime = runtime_state(&state_value, &secrets)?;
    let restart_url = required_text(&runtime, "/server/canonical_url")?.to_owned();
    let token_strategy = state_value
        .pointer("/github/strategy")
        .and_then(Value::as_str)
        == Some("token");
    let dev_token = if token_strategy {
        Some(format!("fabro_dev_{}", random_hex()?))
    } else {
        None
    };
    let session_secret = random_hex()?;
    let vault = state.vault()?;
    let scope = VaultScope::new(ORG, PROJECT)?;
    persist_secrets(
        &vault,
        &mut transaction,
        &scope,
        &secrets,
        &session_secret,
        dev_token.as_deref(),
    )
    .await?;
    let projects = sqlx::query_scalar::<_, String>(
        "SELECT id::text FROM factory_projects WHERE org_id = $1 ORDER BY created_at, id FOR UPDATE",
    )
    .bind(ORG)
    .fetch_all(&mut *transaction)
    .await?;
    if projects.is_empty() {
        factory_projects::create_in(
            &mut *transaction,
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
    }
    sqlx::query(
        "UPDATE public.scarlett_install_session
         SET state = $4, secrets = NULL, token_hash = '', pending_github_app = NULL,
             finished_at = now(), finish_started_at = NULL, updated_at = now()
         WHERE org_id = $1 AND project_id = $2 AND id = $3 AND finished_at IS NULL",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(SESSION)
    .bind(runtime)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(FinishOutcome {
        restart_url,
        dev_token,
    })
}

fn required_text<'a>(value: &'a Value, pointer: &str) -> Result<&'a str, StoreError> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| StoreError::Invalid(format!("missing install value at {pointer}")))
}

fn random_hex() -> Result<String, StoreError> {
    let mut bytes = [0_u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| StoreError::Random)?;
    Ok(hex::encode(bytes))
}

fn runtime_state(state: &Value, secrets: &Value) -> Result<Value, StoreError> {
    let server = sanitize(state.get("server"), &["canonical_url"]);
    let object_store = sanitize(
        state.get("object_store"),
        &[
            "provider",
            "root",
            "bucket",
            "region",
            "endpoint",
            "credential_mode",
        ],
    );
    let sandbox = sanitize(state.get("sandbox"), &["provider", "allow_local"]);
    let mut github = sanitize(
        state.get("github"),
        &[
            "strategy",
            "username",
            "owner",
            "app_name",
            "slug",
            "allowed_username",
        ],
    );
    if let Some(target) = github.as_object_mut() {
        for field in ["app_id", "client_id"] {
            if let Some(value) = secrets.pointer(&format!("/github/{field}")) {
                target.insert(field.to_owned(), value.clone());
            }
        }
        target.insert(
            "token_saved".to_owned(),
            Value::Bool(saved_text(secrets.pointer("/github/token"))),
        );
        target.insert(
            "app_secrets_saved".to_owned(),
            Value::Bool(
                saved_text(secrets.pointer("/github/client_secret"))
                    && saved_text(secrets.pointer("/github/pem")),
            ),
        );
    }
    let providers = secrets
        .pointer("/llm/providers")
        .and_then(Value::as_array)
        .map(|providers| {
            providers
                .iter()
                .filter_map(|provider| {
                    Some(json!({
                        "provider": provider.get("provider")?.as_str()?,
                        "configured": saved_text(provider.get("api_key")),
                    }))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Ok(json!({
        "server": server,
        "object_store": object_store,
        "sandbox": sandbox,
        "llm": {"providers": providers},
        "github": github,
    }))
}

fn sanitize(value: Option<&Value>, fields: &[&str]) -> Value {
    let mut target = Map::new();
    for field in fields {
        if let Some(value) = value.and_then(|value| value.get(*field)) {
            target.insert((*field).to_owned(), value.clone());
        }
    }
    Value::Object(target)
}

fn saved_text(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|value| !value.is_empty())
}

async fn persist_secrets(
    vault: &VaultStore,
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &VaultScope,
    secrets: &Value,
    session_secret: &str,
    dev_token: Option<&str>,
) -> Result<(), StoreError> {
    vault
        .set_secret_in(
            transaction,
            scope,
            "SCARLETT_SESSION_SECRET",
            session_secret,
            SecretType::Token,
            None,
        )
        .await?;
    if let Some(dev_token) = dev_token {
        vault
            .set_secret_in(
                transaction,
                scope,
                "SCARLETT_DEV_TOKEN",
                dev_token,
                SecretType::Token,
                None,
            )
            .await?;
    }
    if let Some(providers) = secrets.pointer("/llm/providers").and_then(Value::as_array) {
        for provider in providers {
            let name = provider
                .get("provider")
                .and_then(Value::as_str)
                .ok_or_else(|| StoreError::Invalid("LLM provider is required".to_owned()))?;
            let secret_name = super::probes::secret_name(name).map_err(StoreError::Invalid)?;
            let api_key = required_text(provider, "/api_key")?;
            vault
                .set_secret_in(
                    transaction,
                    scope,
                    secret_name,
                    api_key,
                    SecretType::Token,
                    None,
                )
                .await?;
        }
    }
    persist_optional(
        vault,
        transaction,
        scope,
        "GITHUB_ACCESS_TOKEN",
        secrets.pointer("/github/token"),
        SecretType::Token,
    )
    .await?;
    persist_optional(
        vault,
        transaction,
        scope,
        "GITHUB_APP_CLIENT_SECRET",
        secrets.pointer("/github/client_secret"),
        SecretType::Token,
    )
    .await?;
    persist_optional(
        vault,
        transaction,
        scope,
        "GITHUB_APP_WEBHOOK_SECRET",
        secrets.pointer("/github/webhook_secret"),
        SecretType::Token,
    )
    .await?;
    persist_optional(
        vault,
        transaction,
        scope,
        "GITHUB_APP_PRIVATE_KEY",
        secrets.pointer("/github/pem"),
        SecretType::File,
    )
    .await?;
    persist_optional(
        vault,
        transaction,
        scope,
        "SCARLETT_AWS_ACCESS_KEY_ID",
        secrets.pointer("/object_store/access_key_id"),
        SecretType::Token,
    )
    .await?;
    persist_optional(
        vault,
        transaction,
        scope,
        "SCARLETT_AWS_SECRET_ACCESS_KEY",
        secrets.pointer("/object_store/secret_access_key"),
        SecretType::Token,
    )
    .await?;
    Ok(())
}

async fn persist_optional(
    vault: &VaultStore,
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &VaultScope,
    name: &str,
    value: Option<&Value>,
    secret_type: SecretType,
) -> Result<(), StoreError> {
    if let Some(value) = value
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
    {
        vault
            .set_secret_in(transaction, scope, name, value, secret_type, None)
            .await?;
    } else {
        vault.remove_secret_in(transaction, scope, name).await?;
    }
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
