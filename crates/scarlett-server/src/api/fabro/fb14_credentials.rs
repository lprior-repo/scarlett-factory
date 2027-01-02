#![forbid(unsafe_code)]

//! Project-scoped [`CredentialStore`] backed by the server's encrypted provider
//! credential table.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::Value;

use super::super::{
    ProjectReads, factory_model_credential_reads, factory_model_credential_reads::Scope,
    factory_projects,
};
use super::fb14_catalog::catalog_provider_for_credential;
use super::models::{Caller, Catalog, Credential, CredentialStore};

#[derive(Clone)]
pub struct StorageCredentials {
    storage: Arc<ProjectReads>,
    catalog: Arc<Catalog>,
}

impl StorageCredentials {
    pub fn new(storage: Arc<ProjectReads>, catalog: Arc<Catalog>) -> Self {
        Self { storage, catalog }
    }
}

impl CredentialStore for StorageCredentials {
    fn configured(
        &self,
        caller: &Caller,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<Credential>, String>> + Send + '_>> {
        let storage = Arc::clone(&self.storage);
        let catalog = Arc::clone(&self.catalog);
        let caller = caller.clone();
        Box::pin(async move {
            let personal_only = project_model_scope(&storage, &caller).await?;
            let rows = factory_model_credential_reads::read_secret_rows(
                &storage.pool,
                &caller.org_id,
                &caller.user_id,
                &storage.sandbox_env_key,
            )
            .await
            .map_err(|error| error.to_string())?;
            let mut seen = HashSet::new();
            let mut credentials = Vec::new();
            // Personal rows come first; the first row for a provider wins so a
            // personal key takes precedence over the organization key.
            for row in rows {
                if personal_only && row.scope != Scope::User {
                    continue;
                }
                let provider = catalog_provider_for_credential(&row.provider).to_owned();
                if catalog.provider(&provider).is_none() || !seen.insert(provider.clone()) {
                    continue;
                }
                let (secret, issue) = api_key(&row.secret, row.refresh_failed);
                credentials.push(Credential {
                    provider,
                    secret,
                    issue,
                });
            }
            Ok(credentials)
        })
    }
}

/// Decrypts the stored `{"type":"api_key","key":...}` document. Non-api-key
/// secrets (oauth and friends) cannot authenticate a plain HTTP request, so they
/// surface as a configuration issue instead of a usable key.
fn api_key(secret: &Value, refresh_failed: bool) -> (String, Option<String>) {
    let kind = secret.get("type").and_then(Value::as_str);
    if kind != Some("api_key") {
        return (
            String::new(),
            Some(format!(
                "credential type '{}' is not an api key",
                kind.unwrap_or("unknown")
            )),
        );
    }
    let key = secret
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let issue = if refresh_failed {
        Some("credential refresh previously failed".to_owned())
    } else if key.trim().is_empty() {
        Some("api key is blank".to_owned())
    } else {
        None
    };
    (key, issue)
}

/// `modelScope: "user"` means personal credentials only; every other scope can
/// use both personal and organization rows.
pub(super) async fn project_model_scope(
    storage: &ProjectReads,
    caller: &Caller,
) -> Result<bool, String> {
    let project = factory_projects::get(&storage.pool, &caller.org_id, &caller.project_id)
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("unknown project '{}'", caller.project_id))?;
    Ok(project
        .get("project")
        .and_then(|project| project.get("modelScope"))
        .and_then(Value::as_str)
        == Some("user"))
}
