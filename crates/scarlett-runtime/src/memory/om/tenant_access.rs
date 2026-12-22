use std::collections::HashSet;

use super::config::auth_provider_id;
use super::config_routes::{CatalogModel, FIXED_ACCESS_PROVIDERS, js_trim};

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
}

impl TenantAccess<'_> {
    fn has_model_key(&self, provider: &str) -> bool {
        self.catalog
            .iter()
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
            Some(TenantCredentialKind::ApiKey(key)) => !js_trim(key).is_empty(),
            None => false,
        }
    }

    pub fn reachable_providers(&self) -> HashSet<String> {
        FIXED_ACCESS_PROVIDERS
            .into_iter()
            .chain(self.catalog.iter().map(|m| m.provider.as_str()))
            .filter(|provider| self.reachable(provider))
            .map(str::to_owned)
            .collect()
    }
}
