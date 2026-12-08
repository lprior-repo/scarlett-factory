//! The model-credential adapter shared by the native session runtime, the title generator and
//! the Forge: one async read of the encrypted `model_provider_credentials` rows for the run's
//! scope, decrypted into a snapshot, then the pure resolver in `factory_turn::provider_resolution`.
//!
//! Nothing here blocks on the database from synchronous code. The principal and scope come from
//! the authenticated caller, never from request metadata. Credential values have no `Debug` or
//! `Display` output: the `StoredCredential` and `ResolvedCredential` types redact their keys.

use std::collections::HashMap;
use std::sync::Arc;

use factory_turn::FactoryError;
use factory_turn::default_model::ProviderDefaults;
use factory_turn::ports::CredentialScope;
use factory_turn::provider_resolution::{
    CredentialRows, ResolveError, ResolvedProvider, StoredCredential, TenantProviderDefaults,
    resolve_provider, stored_owner_user_id,
};
use serde_json::Value;
use sqlx::{PgPool, types::Json};

/// Opens one encrypted `data` envelope from `model_provider_credentials`. The composition root
/// implements it with the process's configured key. `None` means the envelope does not open.
pub trait CredentialDecryptor: Send + Sync {
    fn decrypt(&self, stored: Value) -> Option<Value>;
}

/// The decrypted credential rows for one tenant and one scope's owner. A lookup for another org
/// or owner is an error rather than an answer from this snapshot.
pub struct CredentialSnapshot {
    org_id: String,
    owner_user_id: Option<String>,
    rows: HashMap<String, StoredCredential>,
}

impl CredentialRows for CredentialSnapshot {
    fn get(
        &self,
        org_id: &str,
        owner_user_id: Option<&str>,
        provider: &str,
    ) -> Result<Option<StoredCredential>, FactoryError> {
        if org_id != self.org_id || owner_user_id != self.owner_user_id.as_deref() {
            return Err(FactoryError::new(
                "credential snapshot read outside its tenant scope",
            ));
        }
        Ok(self.rows.get(provider).cloned())
    }
}

/// The provider credential policy for a process: its pool, its decryptor, and the providers the
/// operator opted into for deployment credentials.
pub struct ModelCredentials {
    pool: PgPool,
    decryptor: Arc<dyn CredentialDecryptor>,
    deployment_providers: Vec<String>,
}

impl ModelCredentials {
    pub fn new(
        pool: PgPool,
        decryptor: Arc<dyn CredentialDecryptor>,
        deployment_providers: Vec<String>,
    ) -> Self {
        Self {
            pool,
            decryptor,
            deployment_providers,
        }
    }

    /// The credential `model_id` (`provider/model`) authenticates with under `scope`. A failure
    /// never retries against another scope, the server environment, or another user's row.
    pub async fn resolve(
        &self,
        org_id: &str,
        principal_user_id: &str,
        scope: CredentialScope,
        model_id: &str,
    ) -> Result<ResolvedProvider, ResolveError> {
        let snapshot = self.snapshot(org_id, principal_user_id, scope).await?;
        let deployment = self.deployment_refs();
        resolve_provider(
            &snapshot,
            &deployment,
            org_id,
            principal_user_id,
            scope,
            model_id,
        )
    }

    /// The default model for a tenant's new threads, or `None` to keep `current_model`.
    pub async fn default_model(
        &self,
        org_id: &str,
        principal_user_id: &str,
        scope: CredentialScope,
        current_model: Option<&str>,
    ) -> Result<Option<String>, ResolveError> {
        let snapshot = self.snapshot(org_id, principal_user_id, scope).await?;
        let deployment = self.deployment_refs();
        TenantProviderDefaults {
            rows: &snapshot,
            deployment_providers: &deployment,
        }
        .resolve(org_id, principal_user_id, scope, current_model)
        .map_err(|error| ResolveError::Store(error.to_string()))
    }

    fn deployment_refs(&self) -> Vec<&str> {
        self.deployment_providers
            .iter()
            .map(String::as_str)
            .collect()
    }

    /// Loads and decrypts the one owner's rows that `scope` reads. An unreadable row fails the
    /// whole snapshot, so a turn never runs on a partly understood credential set.
    async fn snapshot(
        &self,
        org_id: &str,
        principal_user_id: &str,
        scope: CredentialScope,
    ) -> Result<CredentialSnapshot, ResolveError> {
        let owner = stored_owner_user_id(scope, principal_user_id);
        let records: Vec<(String, Json<Value>)> = match owner {
            Some(user_id) => sqlx::query_as(
                "SELECT provider, data FROM model_provider_credentials \
                 WHERE org_id = $1 AND user_id = $2",
            )
            .bind(org_id)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await,
            None => sqlx::query_as(
                "SELECT provider, data FROM model_provider_credentials \
                 WHERE org_id = $1 AND user_id IS NULL",
            )
            .bind(org_id)
            .fetch_all(&self.pool)
            .await,
        }
        .map_err(|error| ResolveError::Store(format!("credential storage read failed: {error}")))?;

        let mut rows = HashMap::with_capacity(records.len());
        for (provider, Json(stored)) in records {
            let secret = self.decryptor.decrypt(stored).ok_or_else(|| {
                ResolveError::Store(format!(
                    "stored credential for `{provider}` cannot be decrypted"
                ))
            })?;
            let credential = match secret.get("type").and_then(Value::as_str) {
                Some("api_key") => {
                    let key = secret
                        .get("key")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            ResolveError::Store(format!(
                                "stored api key for `{provider}` has no key"
                            ))
                        })?;
                    StoredCredential::ApiKey {
                        key: key.to_owned(),
                    }
                }
                Some("oauth") => StoredCredential::OAuth,
                _ => {
                    return Err(ResolveError::Store(format!(
                        "stored credential for `{provider}` has an unknown type"
                    )));
                }
            };
            rows.insert(provider, credential);
        }
        Ok(CredentialSnapshot {
            org_id: org_id.to_owned(),
            owner_user_id: owner.map(str::to_owned),
            rows,
        })
    }
}
