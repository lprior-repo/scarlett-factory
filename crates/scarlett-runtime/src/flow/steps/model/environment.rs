use std::path::{Path, PathBuf};
use tokio::io::AsyncReadExt;

use crate::api_vault::{VaultError, VaultScope, VaultStore};
use serde_json::Value;
use sqlx::PgPool;

use super::Model;

#[derive(Debug, thiserror::Error)]
pub enum ModelEnvironmentError {
    #[error("vault lookup failed")]
    Vault(#[from] VaultError),
    #[error("model credential is absent")]
    MissingCredential,
    #[error("invalid model environment")]
    Invalid,
    #[error("model initialization failed")]
    Model(#[from] sqlx::Error),
}

impl Model {
    pub async fn from_vault(
        base: &str,
        pool: PgPool,
        vault: &VaultStore,
        scope: &VaultScope,
        credential: &str,
        home: PathBuf,
    ) -> Result<Self, ModelEnvironmentError> {
        if !home.is_absolute() || home.components().count() > 64 {
            return Err(ModelEnvironmentError::Invalid);
        }
        let bearer = vault.secret_value(scope, credential).await?
            .ok_or(ModelEnvironmentError::MissingCredential)?;
        let mut model = Self::new(base, bearer, pool)?;
        model.home = Some(home);
        model.vault_project = Some(scope.project_id().to_owned());
        Ok(model)
    }
}

pub(super) async fn load_skill(home: Option<&Path>, config: &mut Value) -> Result<(), &'static str> {
    let Some(home) = home else { return Ok(()); };
    let Some(prompt) = config.get("prompt").and_then(Value::as_str) else { return Ok(()); };
    let Some(command) = prompt.strip_prefix('/') else { return Ok(()); };
    let name = command.split_whitespace().next().ok_or("model_config")?;
    if name.len() > 64 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err("model_config");
    }
    if config.get("skills").and_then(Value::as_object).is_some_and(|skills| skills.contains_key(name)) {
        return Ok(());
    }
    let name = name.to_owned();
    let root = match tokio::fs::canonicalize(home.join("skills")).await {
        Ok(root) => root,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("model_skill"),
    };
    let path = match tokio::fs::canonicalize(root.join(&name).join("SKILL.md")).await {
        Ok(path) if path.starts_with(&root) => path,
        Ok(_) => return Err("model_skill"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("model_skill"),
    };
    let file = tokio::fs::File::open(path).await.map_err(|_| "model_skill")?;
    let mut bytes = Vec::new();
    file.take(65537).read_to_end(&mut bytes).await.map_err(|_| "model_skill")?;
    if bytes.len() > 65536 { return Err("model_skill"); }
    let text = String::from_utf8(bytes).map_err(|_| "model_skill")?;
    let object = config.as_object_mut().ok_or("model_config")?;
    let skills = object.entry("skills").or_insert_with(|| Value::Object(Default::default()));
    skills.as_object_mut().ok_or("model_config")?.insert(name, Value::String(text));
    Ok(())
}
