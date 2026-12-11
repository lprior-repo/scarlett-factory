//! Provider access for a tenant caller: `buildProviderAccess`'s tenant branch in
//! `@mastra/factory` `routes/config.js` (l467-484), with the catalog it reads from
//! `listCatalogModels` (l55-67). The caller passes only the user-scoped credential rows
//! (`tenantCredentials.filter(scope === "user")`, l781), so the lookup is a plain provider match.

use std::collections::HashSet;

use super::config::auth_provider_id;
use super::config_routes::{CatalogModel, FIXED_ACCESS_PROVIDERS, MASTRA_PROVIDER, js_trim};

/// `DEPLOYMENT_MODEL_PROVIDERS` (l431): access comes from the deployment list and a catalog key.
const DEPLOYMENT_MODEL_PROVIDERS: [&str; 2] = ["amazon-bedrock", "google-vertex"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialScope {
    User,
    Org,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TenantCredentialKind {
    OAuth,
    ApiKey(String),
}

/// One stored credential row the tenant can read (`listCredentials`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantCredential {
    pub scope: CredentialScope,
    pub provider: String,
    pub kind: TenantCredentialKind,
}

/// The inputs of a tenant's provider access.
pub struct TenantAccess<'a> {
    /// The user-scoped credential rows.
    pub records: Vec<&'a TenantCredential>,
    pub deployment_providers: &'a [String],
    pub catalog: &'a [CatalogModel],
    /// The Mastra Gateway's models, used only when the catalog has no `mastra` model.
    pub gateway_models: &'a [CatalogModel],
    pub gateway_key: bool,
}

impl TenantAccess<'_> {
    /// The catalog a tenant sees: its own models, plus the gateway's when it has no `mastra` model.
    fn models(&self) -> impl Iterator<Item = &CatalogModel> + '_ {
        let gateway: &[CatalogModel] = if self.catalog.iter().any(|m| m.provider == MASTRA_PROVIDER)
        {
            &[]
        } else {
            self.gateway_models
        };
        self.catalog.iter().chain(gateway)
    }

    fn has_model_key(&self, provider: &str) -> bool {
        self.models()
            .any(|m| m.provider == provider && m.has_api_key)
    }

    /// `accessLevel`'s tenant branch (l472-478): whether the provider is reachable.
    fn reachable(&self, provider: &str) -> bool {
        if DEPLOYMENT_MODEL_PROVIDERS.contains(&provider) {
            return self.deployment_providers.iter().any(|p| p == provider)
                && self.has_model_key(provider);
        }
        let granting = self
            .records
            .iter()
            .find(|r| r.scope == CredentialScope::User && r.provider == auth_provider_id(provider))
            .or_else(|| {
                self.records.iter().find(|r| {
                    r.scope == CredentialScope::Org && r.provider == auth_provider_id(provider)
                })
            })
            .map(|r| &r.kind);
        match granting {
            Some(TenantCredentialKind::OAuth) => true,
            Some(TenantCredentialKind::ApiKey(key)) if !js_trim(key).is_empty() => true,
            _ => provider == MASTRA_PROVIDER && self.gateway_key,
        }
    }

    /// The providers whose access is truthy, over the fixed providers and every catalog provider.
    pub fn reachable_providers(&self) -> HashSet<String> {
        FIXED_ACCESS_PROVIDERS
            .into_iter()
            .chain(self.models().map(|m| m.provider.as_str()))
            .filter(|provider| self.reachable(provider))
            .map(str::to_owned)
            .collect()
    }
}
