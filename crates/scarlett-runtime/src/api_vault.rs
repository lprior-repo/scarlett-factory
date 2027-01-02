use std::path::{Component, Path};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use jiff::Timestamp;
use ring::{
    aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};

#[path = "api_vault/run_secrets.rs"]
pub mod run_secrets;

const NONCE_BYTES: usize = 12;
const MAX_SCOPE_BYTES: usize = 256;
const TAG_BYTES: usize = 16;
const ENVELOPE_VERSION: u8 = 1;
const SCHEMA_LOCK_TIMEOUT: &str = "30s";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretType {
    Token,
    Oauth,
    File,
}

impl SecretType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Token => "token",
            Self::Oauth => "oauth",
            Self::File => "file",
        }
    }

    fn parse(value: &str) -> Result<Self, VaultError> {
        match value {
            "token" => Ok(Self::Token),
            "oauth" => Ok(Self::Oauth),
            "file" => Ok(Self::File),
            _ => Err(VaultError::Corrupt("invalid stored secret type")),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SecretMetadata {
    pub name: String,
    #[serde(rename = "type")]
    pub secret_type: SecretType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Clone, Eq, PartialEq, Serialize)]
pub struct Variable {
    pub name: String,
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl std::fmt::Debug for Variable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Variable")
            .field("name", &self.name)
            .field("value", &"<redacted>")
            .field("description", &self.description)
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VaultScope {
    org_id: String,
    project_id: String,
}

impl VaultScope {
    pub fn new(
        org_id: impl Into<String>,
        project_id: impl Into<String>,
    ) -> Result<Self, VaultError> {
        let org_id = org_id.into();
        let project_id = project_id.into();
        validate_scope_part(&org_id, "org_id")?;
        validate_scope_part(&project_id, "project_id")?;
        Ok(Self { org_id, project_id })
    }

    pub fn org_id(&self) -> &str {
        &self.org_id
    }

    pub fn project_id(&self) -> &str {
        &self.project_id
    }
}

#[derive(Clone)]
pub struct VaultStore {
    pool: PgPool,
    key: LessSafeKey,
}

impl std::fmt::Debug for VaultStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("VaultStore").finish_non_exhaustive()
    }
}

#[derive(thiserror::Error)]
pub enum VaultError {
    #[error("invalid {0}")]
    InvalidScope(&'static str),
    #[error("invalid secret name")]
    InvalidSecretName,
    #[error("invalid variable name")]
    InvalidVariableName,
    #[error("{0} is a bootstrap secret; configure it with process env or server.env")]
    BootstrapSecret(String),
    #[error("secret not found: {0}")]
    SecretNotFound(String),
    #[error("variable not found: {0}")]
    VariableNotFound(String),
    #[error("{0} contains a NUL character")]
    Nul(&'static str),
    #[error("invalid oauth credential JSON")]
    InvalidOauth,
    #[error("stored vault data is invalid: {0}")]
    Corrupt(&'static str),
    #[error("vault encryption failed")]
    Encryption,
    #[error("database error")]
    Database(#[from] sqlx::Error),
}

impl std::fmt::Debug for VaultError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidScope(_) => formatter.write_str("InvalidScope"),
            Self::InvalidSecretName => formatter.write_str("InvalidSecretName"),
            Self::InvalidVariableName => formatter.write_str("InvalidVariableName"),
            Self::BootstrapSecret(_) => formatter.write_str("BootstrapSecret"),
            Self::SecretNotFound(_) => formatter.write_str("SecretNotFound"),
            Self::VariableNotFound(_) => formatter.write_str("VariableNotFound"),
            Self::Nul(_) => formatter.write_str("Nul"),
            Self::InvalidOauth => formatter.write_str("InvalidOauth"),
            Self::Corrupt(_) => formatter.write_str("Corrupt"),
            Self::Encryption => formatter.write_str("Encryption"),
            Self::Database(_) => formatter.write_str("Database"),
        }
    }
}

#[derive(Deserialize)]
struct OAuthCredential {
    #[allow(dead_code)]
    tokens: OAuthTokens,
    #[allow(dead_code)]
    config: OAuthConfig,
    #[allow(dead_code)]
    account_id: Option<String>,
}

#[derive(Deserialize)]
struct OAuthTokens {
    #[allow(dead_code)]
    access_token: String,
    #[allow(dead_code)]
    refresh_token: Option<String>,
    #[allow(dead_code)]
    expires_at: Timestamp,
}

#[derive(Deserialize)]
struct OAuthConfig {
    #[allow(dead_code)]
    auth_url: String,
    #[allow(dead_code)]
    token_url: String,
    #[allow(dead_code)]
    client_id: String,
    #[allow(dead_code)]
    scopes: Vec<String>,
    #[allow(dead_code)]
    redirect_uri: Option<String>,
    #[allow(dead_code)]
    use_pkce: bool,
}

impl VaultStore {
    pub fn new(pool: PgPool, key_bytes: [u8; 32]) -> Result<Self, VaultError> {
        let key = UnboundKey::new(&AES_256_GCM, &key_bytes).map_err(|_| VaultError::Encryption)?;
        Ok(Self {
            pool,
            key: LessSafeKey::new(key),
        })
    }

    pub fn from_base64_key(pool: PgPool, encoded: &str) -> Result<Self, VaultError> {
        let bytes = BASE64
            .decode(encoded)
            .map_err(|_| VaultError::Corrupt("invalid vault key encoding"))?;
        let key_bytes: [u8; 32] = bytes
            .try_into()
            .map_err(|_| VaultError::Corrupt("vault key must contain 32 bytes"))?;
        Self::new(pool, key_bytes)
    }

    pub fn from_config_key(pool: PgPool, raw: &str) -> Result<Self, VaultError> {
        let digest = Sha256::digest(format!("scarlett-api-vault\0{raw}").as_bytes());
        let key_bytes: [u8; 32] = digest
            .as_slice()
            .try_into()
            .map_err(|_| VaultError::Corrupt("vault key derivation produced a short digest"))?;
        Self::new(pool, key_bytes)
    }

    pub async fn ensure_schema_in(
        transaction: &mut Transaction<'_, Postgres>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT set_config('lock_timeout', $1, true)")
            .bind(SCHEMA_LOCK_TIMEOUT)
            .execute(&mut **transaction)
            .await?;
        sqlx::query("SELECT pg_advisory_xact_lock(541732901)")
            .execute(&mut **transaction)
            .await?;
        sqlx::raw_sql(include_str!("../../../migrations/0180-api-vault.sql"))
            .execute(&mut **transaction)
            .await
            .map(|_| ())
    }

    pub async fn list_secrets(
        &self,
        scope: &VaultScope,
    ) -> Result<Vec<SecretMetadata>, VaultError> {
        let rows = sqlx::query(
            "SELECT name, secret_type, description, \
             to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS created_at, \
             to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS updated_at \
             FROM public.scarlett_api_secrets WHERE org_id = $1 AND project_id = $2 ORDER BY name COLLATE \"C\"",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(secret_metadata).collect()
    }

    pub async fn set_secret(
        &self,
        scope: &VaultScope,
        name: &str,
        value: &str,
        secret_type: SecretType,
        description: Option<&str>,
    ) -> Result<SecretMetadata, VaultError> {
        validate_bootstrap_name(name)?;
        validate_secret_name(name, secret_type)?;
        validate_text(value, description)?;
        if secret_type == SecretType::Oauth {
            validate_oauth(value)?;
        }
        let encrypted = self.encrypt(scope, name, value)?;
        let now = Timestamp::now();
        let row = sqlx::query(
            "INSERT INTO public.scarlett_api_secrets \
             (org_id, project_id, name, secret_type, value_enc, description, revision, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, 1, $7::timestamptz, $7::timestamptz) \
             ON CONFLICT (org_id, project_id, name) DO UPDATE SET \
             secret_type = EXCLUDED.secret_type, value_enc = EXCLUDED.value_enc, \
             description = COALESCE(EXCLUDED.description, public.scarlett_api_secrets.description), \
             revision = public.scarlett_api_secrets.revision + 1, updated_at = EXCLUDED.updated_at \
             RETURNING name, secret_type, description, \
             to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS created_at, \
             to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS updated_at",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(name)
        .bind(secret_type.as_str())
        .bind(encrypted)
        .bind(description)
        .bind(now.to_string())
        .fetch_one(&self.pool)
        .await?;
        secret_metadata(&row)
    }

    pub async fn set_secret_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        scope: &VaultScope,
        name: &str,
        value: &str,
        secret_type: SecretType,
        description: Option<&str>,
    ) -> Result<(), VaultError> {
        validate_bootstrap_name(name)?;
        validate_secret_name(name, secret_type)?;
        validate_text(value, description)?;
        if secret_type == SecretType::Oauth {
            validate_oauth(value)?;
        }
        let encrypted = self.encrypt(scope, name, value)?;
        let now = Timestamp::now();
        sqlx::query(
            "INSERT INTO public.scarlett_api_secrets \
             (org_id, project_id, name, secret_type, value_enc, description, revision, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, 1, $7::timestamptz, $7::timestamptz) \
             ON CONFLICT (org_id, project_id, name) DO UPDATE SET \
             secret_type = EXCLUDED.secret_type, value_enc = EXCLUDED.value_enc, \
             description = COALESCE(EXCLUDED.description, public.scarlett_api_secrets.description), \
             revision = public.scarlett_api_secrets.revision + 1, updated_at = EXCLUDED.updated_at",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(name)
        .bind(secret_type.as_str())
        .bind(encrypted)
        .bind(description)
        .bind(now.to_string())
        .execute(&mut **transaction)
        .await?;
        Ok(())
    }

    pub async fn remove_secret_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        scope: &VaultScope,
        name: &str,
    ) -> Result<(), VaultError> {
        if name.contains('\0') {
            return Err(VaultError::SecretNotFound(name.to_owned()));
        }
        sqlx::query(
            "DELETE FROM public.scarlett_api_secrets WHERE org_id = $1 AND project_id = $2 AND name = $3",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(name)
        .execute(&mut **transaction)
        .await?;
        Ok(())
    }

    pub async fn secret_value_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        scope: &VaultScope,
        name: &str,
    ) -> Result<Option<String>, VaultError> {
        let row = sqlx::query(
            "SELECT value_enc FROM public.scarlett_api_secrets \
             WHERE org_id = $1 AND project_id = $2 AND name = $3",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(name)
        .fetch_optional(&mut **transaction)
        .await?;
        row.map(|row| {
            let encrypted: String = row.try_get("value_enc")?;
            self.decrypt(scope, name, &encrypted).map(Some)
        })
        .transpose()
        .map(|value| value.flatten())
    }

    pub async fn remove_secret(&self, scope: &VaultScope, name: &str) -> Result<(), VaultError> {
        if name.contains('\0') {
            return Err(VaultError::SecretNotFound(name.to_owned()));
        }
        let result = sqlx::query(
            "DELETE FROM public.scarlett_api_secrets WHERE org_id = $1 AND project_id = $2 AND name = $3",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(name)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(VaultError::SecretNotFound(name.to_owned()));
        }
        Ok(())
    }

    pub async fn secret_value(
        &self,
        scope: &VaultScope,
        name: &str,
    ) -> Result<Option<String>, VaultError> {
        let row = sqlx::query(
            "SELECT value_enc FROM public.scarlett_api_secrets \
             WHERE org_id = $1 AND project_id = $2 AND name = $3",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(name)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            let encrypted: String = row.try_get("value_enc")?;
            self.decrypt(scope, name, &encrypted).map(Some)
        })
        .transpose()
        .map(|value| value.flatten())
    }

    async fn token_value(&self, scope: &VaultScope, name: &str) -> Result<Option<String>, VaultError> {
        let row = sqlx::query(
            "SELECT value_enc FROM public.scarlett_api_secrets \
             WHERE org_id = $1 AND project_id = $2 AND name = $3 AND secret_type = 'token'",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(name)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            let encrypted: String = row.try_get("value_enc")?;
            self.decrypt(scope, name, &encrypted)
        })
        .transpose()
    }

    pub async fn list_variables(&self, scope: &VaultScope) -> Result<Vec<Variable>, VaultError> {
        let rows = sqlx::query(
            "SELECT name, value, description, \
             to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS created_at, \
             to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS updated_at \
             FROM public.scarlett_api_variables WHERE org_id = $1 AND project_id = $2 ORDER BY name COLLATE \"C\"",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(variable_from_row).collect()
    }

    pub async fn get_variable(
        &self,
        scope: &VaultScope,
        name: &str,
    ) -> Result<Option<Variable>, VaultError> {
        validate_variable_name(name)?;
        let row = sqlx::query(
            "SELECT name, value, description, \
             to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS created_at, \
             to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS updated_at \
             FROM public.scarlett_api_variables WHERE org_id = $1 AND project_id = $2 AND name = $3",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(name)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(variable_from_row).transpose()
    }

    pub async fn set_variable(
        &self,
        scope: &VaultScope,
        name: &str,
        value: &str,
        description: Option<&str>,
    ) -> Result<Variable, VaultError> {
        self.write_variable(scope, name, value, description, false)
            .await
    }

    pub async fn update_variable(
        &self,
        scope: &VaultScope,
        name: &str,
        value: &str,
        description: Option<&str>,
    ) -> Result<Variable, VaultError> {
        self.write_variable(scope, name, value, description, true)
            .await
    }

    async fn write_variable(
        &self,
        scope: &VaultScope,
        name: &str,
        value: &str,
        description: Option<&str>,
        require_existing: bool,
    ) -> Result<Variable, VaultError> {
        validate_variable_name(name)?;
        validate_text(value, description)?;
        let now = Timestamp::now();
        let statement = if require_existing {
            "UPDATE public.scarlett_api_variables SET value = $3, \
             description = COALESCE($4, description), updated_at = $5::timestamptz \
             WHERE org_id = $1 AND project_id = $2 AND name = $6 \
             RETURNING name, value, description, \
             to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS created_at, \
             to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS updated_at"
        } else {
            "INSERT INTO public.scarlett_api_variables \
             (org_id, project_id, name, value, description, created_at, updated_at) \
             VALUES ($1, $2, $6, $3, $4, $5::timestamptz, $5::timestamptz) \
             ON CONFLICT (org_id, project_id, name) DO UPDATE SET value = EXCLUDED.value, \
             description = COALESCE(EXCLUDED.description, public.scarlett_api_variables.description), \
             updated_at = EXCLUDED.updated_at \
             RETURNING name, value, description, \
             to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS created_at, \
             to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS updated_at"
        };
        let row = sqlx::query(statement)
            .bind(&scope.org_id)
            .bind(&scope.project_id)
            .bind(value)
            .bind(description)
            .bind(now.to_string())
            .bind(name)
            .fetch_optional(&self.pool)
            .await?;
        let Some(row) = row else {
            return Err(VaultError::VariableNotFound(name.to_owned()));
        };
        variable_from_row(&row)
    }

    pub async fn remove_variable(&self, scope: &VaultScope, name: &str) -> Result<(), VaultError> {
        validate_variable_name(name)?;
        let result = sqlx::query(
            "DELETE FROM public.scarlett_api_variables WHERE org_id = $1 AND project_id = $2 AND name = $3",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .bind(name)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(VaultError::VariableNotFound(name.to_owned()));
        }
        Ok(())
    }

    pub async fn value_map(
        &self,
        scope: &VaultScope,
    ) -> Result<std::collections::HashMap<String, String>, VaultError> {
        let rows = sqlx::query(
            "SELECT name, value FROM public.scarlett_api_variables WHERE org_id = $1 AND project_id = $2",
        )
        .bind(&scope.org_id)
        .bind(&scope.project_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get::<String, _>("name")?,
                    row.try_get::<String, _>("value")?,
                ))
            })
            .collect::<Result<_, sqlx::Error>>()
            .map_err(VaultError::from)
    }

    fn associated_data(scope: &VaultScope, name: &str) -> Vec<u8> {
        let mut data =
            Vec::with_capacity(scope.org_id.len() + scope.project_id.len() + name.len() + 3);
        data.extend_from_slice(&[ENVELOPE_VERSION]);
        data.extend_from_slice(scope.org_id.as_bytes());
        data.push(0);
        data.extend_from_slice(scope.project_id.as_bytes());
        data.push(0);
        data.extend_from_slice(name.as_bytes());
        data
    }

    fn encrypt(&self, scope: &VaultScope, name: &str, value: &str) -> Result<String, VaultError> {
        let mut nonce = [0_u8; NONCE_BYTES];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| VaultError::Encryption)?;
        let mut bytes = value.as_bytes().to_vec();
        let aad = Self::associated_data(scope, name);
        self.key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad),
                &mut bytes,
            )
            .map_err(|_| VaultError::Encryption)?;
        let mut envelope = Vec::with_capacity(1 + NONCE_BYTES + bytes.len());
        envelope.push(ENVELOPE_VERSION);
        envelope.extend_from_slice(&nonce);
        envelope.extend_from_slice(&bytes);
        Ok(BASE64.encode(envelope))
    }

    fn decrypt(&self, scope: &VaultScope, name: &str, encoded: &str) -> Result<String, VaultError> {
        let envelope = BASE64
            .decode(encoded)
            .map_err(|_| VaultError::Corrupt("invalid secret envelope encoding"))?;
        if envelope.len() < 1 + NONCE_BYTES + TAG_BYTES || envelope[0] != ENVELOPE_VERSION {
            return Err(VaultError::Corrupt("invalid secret envelope"));
        }
        let nonce: [u8; NONCE_BYTES] = envelope[1..1 + NONCE_BYTES]
            .try_into()
            .map_err(|_| VaultError::Corrupt("invalid secret nonce"))?;
        let mut bytes = envelope[1 + NONCE_BYTES..].to_vec();
        let aad = Self::associated_data(scope, name);
        let plaintext = self
            .key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad),
                &mut bytes,
            )
            .map_err(|_| VaultError::Corrupt("secret authentication failed"))?;
        String::from_utf8(plaintext.to_vec())
            .map_err(|_| VaultError::Corrupt("invalid secret text"))
    }
}

pub fn validate_bootstrap_name(name: &str) -> Result<(), VaultError> {
    const BOOTSTRAP_SECRETS: &[&str] = &[
        "SESSION_SECRET",
        "SCARLETT_DEV_TOKEN",
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
    ];
    if BOOTSTRAP_SECRETS.contains(&name) {
        return Err(VaultError::BootstrapSecret(name.to_owned()));
    }
    Ok(())
}

pub fn validate_oauth(value: &str) -> Result<(), VaultError> {
    serde_json::from_str::<OAuthCredential>(value)
        .map(|_| ())
        .map_err(|_| VaultError::InvalidOauth)
}

pub fn validate_secret_name(name: &str, secret_type: SecretType) -> Result<(), VaultError> {
    let valid = match secret_type {
        SecretType::Token | SecretType::Oauth => is_env_name(name),
        SecretType::File => {
            name == "GITHUB_APP_PRIVATE_KEY"
                || (name.starts_with('/')
                    && !name.ends_with('/')
                    && !name.contains('\0')
                    && Path::new(name).is_absolute()
                    && !Path::new(name)
                        .components()
                        .any(|part| matches!(part, Component::ParentDir)))
        }
    };
    if valid {
        Ok(())
    } else {
        Err(VaultError::InvalidSecretName)
    }
}

pub fn validate_variable_name(name: &str) -> Result<(), VaultError> {
    if is_env_name(name) {
        Ok(())
    } else {
        Err(VaultError::InvalidVariableName)
    }
}

pub fn validate_text(value: &str, description: Option<&str>) -> Result<(), VaultError> {
    if value.contains('\0') {
        return Err(VaultError::Nul("value"));
    }
    if description.is_some_and(|text| text.contains('\0')) {
        return Err(VaultError::Nul("description"));
    }
    Ok(())
}

fn validate_scope_part(value: &str, name: &'static str) -> Result<(), VaultError> {
    if value.is_empty()
        || value.len() > MAX_SCOPE_BYTES
        || value.chars().any(|ch| ch.is_control() || ch == '\0')
    {
        return Err(VaultError::InvalidScope(name));
    }
    Ok(())
}

fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn stored_timestamp(value: String) -> Result<Timestamp, VaultError> {
    value
        .parse()
        .map_err(|_| VaultError::Corrupt("invalid stored timestamp"))
}

fn secret_metadata(row: &sqlx::postgres::PgRow) -> Result<SecretMetadata, VaultError> {
    let stored_type: String = row.try_get("secret_type")?;
    Ok(SecretMetadata {
        name: row.try_get("name")?,
        secret_type: SecretType::parse(&stored_type)?,
        description: row.try_get("description")?,
        created_at: stored_timestamp(row.try_get("created_at")?)?,
        updated_at: stored_timestamp(row.try_get("updated_at")?)?,
    })
}

fn variable_from_row(row: &sqlx::postgres::PgRow) -> Result<Variable, VaultError> {
    Ok(Variable {
        name: row.try_get("name")?,
        value: row.try_get("value")?,
        description: row.try_get("description")?,
        created_at: stored_timestamp(row.try_get("created_at")?)?,
        updated_at: stored_timestamp(row.try_get("updated_at")?)?,
    })
}
