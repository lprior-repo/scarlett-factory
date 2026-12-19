use std::collections::HashSet;

use super::config::auth_provider_id;
use super::config_routes::{CatalogModel, FIXED_ACCESS_PROVIDERS, MASTRA_PROVIDER, js_trim};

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantCredential {
    pub scope: CredentialScope,
    pub provider: String,
    pub kind: TenantCredentialKind,
}

pub struct TenantAccess<'a> {
    pub records: Vec<&'a TenantCredential>,
    pub deployment_providers: &'a [String],
    pub catalog: &'a [CatalogModel],
    pub gateway_models: &'a [CatalogModel],
    pub gateway_key: bool,
}

impl TenantAccess<'_> {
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

    pub fn reachable_providers(&self) -> HashSet<String> {
        FIXED_ACCESS_PROVIDERS
            .into_iter()
            .chain(self.models().map(|m| m.provider.as_str()))
            .filter(|provider| self.reachable(provider))
            .map(str::to_owned)
            .collect()
    }
}
