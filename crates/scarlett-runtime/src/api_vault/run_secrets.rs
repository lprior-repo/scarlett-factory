use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use super::{VaultError, VaultScope, VaultStore};

const MAX_SECRETS: usize = 256;
const MAX_SECRET_BYTES: usize = 64 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("unknown secret: {0}")]
    Unknown(String),
    #[error("secret masking capacity exceeded")]
    Capacity,
    #[error("secret already exists: {0}")]
    Duplicate(String),
    #[error("secret masker unavailable")]
    Unavailable,
    #[error("vault lookup failed")]
    Vault(#[from] VaultError),
}

#[derive(Clone, Default)]
pub struct SecretMasker {
    values: Arc<RwLock<Vec<String>>>,
}

impl SecretMasker {
    fn register(&self, value: &str) -> Result<(), SecretError> {
        let mut values = self.values.write().map_err(|_| SecretError::Unavailable)?;
        if values.iter().any(|known| known == value) {
            return Ok(());
        }
        if value.is_empty() || value.len() > MAX_SECRET_BYTES || values.len() >= MAX_SECRETS {
            return Err(SecretError::Capacity);
        }
        values.push(value.to_owned());
        values.sort_by_key(|value| std::cmp::Reverse(value.len()));
        Ok(())
    }

    pub fn mask(&self, text: &str) -> Result<String, SecretError> {
        let values = self.values.read().map_err(|_| SecretError::Unavailable)?;
        let mut result = text.to_owned();
        for value in values.iter() {
            result = result.replace(value, "***");
        }
        Ok(result)
    }
}

#[derive(Clone)]
pub struct RunSecrets {
    store: VaultStore,
    scope: VaultScope,
    masker: SecretMasker,
    dynamic: Arc<RwLock<HashMap<String, String>>>,
}

impl RunSecrets {
    pub fn new(store: VaultStore, scope: VaultScope) -> Self {
        Self {
            store,
            scope,
            masker: SecretMasker::default(),
            dynamic: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn masker(&self) -> SecretMasker {
        self.masker.clone()
    }

    pub async fn register(&self, name: &str, value: &str) -> Result<(), SecretError> {
        super::validate_secret_name(name, super::SecretType::Token)?;
        if self.store.secret_value(&self.scope, name).await?.is_some() {
            return Err(SecretError::Duplicate(name.to_owned()));
        }
        let mut dynamic = self.dynamic.write().map_err(|_| SecretError::Unavailable)?;
        if dynamic.contains_key(name) {
            return Err(SecretError::Duplicate(name.to_owned()));
        }
        if dynamic.len() >= MAX_SECRETS {
            return Err(SecretError::Capacity);
        }
        self.masker.register(value)?;
        dynamic.insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    pub async fn resolve(&self, name: &str) -> Result<String, SecretError> {
        {
            let dynamic = self.dynamic.read().map_err(|_| SecretError::Unavailable)?;
            if let Some(value) = dynamic.get(name) {
                return Ok(value.clone());
            }
        }
        let value = self
            .store
            .token_value(&self.scope, name)
            .await?
            .ok_or_else(|| SecretError::Unknown(name.to_owned()))?;
        self.masker.register(&value)?;
        Ok(value)
    }
}
