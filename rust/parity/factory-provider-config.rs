//! Pure projection for Factory's `/web/config/providers` listing.
//!
//! The caller supplies only redacted credential descriptors and catalog facts;
//! this module never reads auth storage, secrets, or process environment.

#![forbid(unsafe_code)]

use indexmap::IndexMap;

use serde::{Deserialize, Serialize};

use super::factory_model_projection::{
    CredentialScope, ProjectionError, collation, get_auth_provider_id,
};

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CatalogCandidate {
    pub provider: String,
    pub api_key_env_var: Option<String>,
    pub has_api_key: bool,
    #[serde(default)]
    pub environment_key_present: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CredentialDescriptor {
    pub provider: String,
    pub scope: CredentialScope,
    pub credential_type: String,
    #[serde(default)]
    pub refresh_failed: bool,
}

#[derive(Clone, Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LocalCredentialDescriptors {
    #[serde(default)]
    pub logged_in_providers: Vec<String>,
    #[serde(default)]
    pub stored_api_key_providers: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CustomProviderDescriptor {
    pub provider_id: String,
    pub scope: CredentialScope,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProviderProjectionInput {
    pub models: Vec<CatalogCandidate>,
    #[serde(default)]
    pub tenant_credentials: Option<Vec<CredentialDescriptor>>,
    #[serde(default)]
    pub local_credentials: LocalCredentialDescriptors,
    #[serde(default)]
    pub deployment_providers: Vec<String>,
    #[serde(default)]
    pub custom_providers: Vec<CustomProviderDescriptor>,
    #[serde(default, rename = "listCustomProvidersFails")]
    pub custom_provider_list_failed: bool,
    #[serde(default)]
    pub connect_with_mastra_account: bool,
    #[serde(default)]
    pub server_gateway_key: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OAuthInfo {
    pub supported: bool,
    pub modes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProviderInfo {
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_var: Option<String>,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_key: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_credential: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_credential_expired: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_credential: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_credential_expired: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth: Option<OAuthInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connect_with_mastra_account: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_key: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom: Option<bool>,
}

pub(crate) fn project(
    input: &ProviderProjectionInput,
) -> Result<Vec<ProviderInfo>, ProjectionError> {
    let collator = collation()?;
    let mut providers = IndexMap::new();
    input.models.iter().for_each(|model| {
        if providers.contains_key(&model.provider) {
            return;
        }
        if input.tenant_credentials.is_some() && is_deployment_provider(&model.provider) {
            if input
                .deployment_providers
                .iter()
                .any(|id| id == &model.provider)
                && input
                    .models
                    .iter()
                    .any(|candidate| candidate.provider == model.provider && candidate.has_api_key)
            {
                providers.insert(model.provider.clone(), deployment_info(&model.provider));
            }
            return;
        }
        providers.insert(model.provider.clone(), provider_info(input, model));
    });
    if !input.custom_provider_list_failed {
        input.custom_providers.iter().for_each(|custom| {
            if providers
                .get(&custom.provider_id)
                .is_some_and(|provider| provider.custom != Some(true))
            {
                return;
            }
            providers.shift_remove(&format!("mastracode/{}", custom.provider_id));
            let info = providers
                .entry(custom.provider_id.clone())
                .or_insert_with(|| custom_info(&custom.provider_id));
            apply_custom_scope(input.tenant_credentials.is_some(), custom, info);
        });
    }
    let mut projected: Vec<_> = providers.into_values().collect();
    projected.sort_by(|left, right| collator.compare(&left.provider, &right.provider));
    Ok(projected)
}

pub(super) fn is_deployment_provider(provider: &str) -> bool {
    matches!(provider, "amazon-bedrock" | "google-vertex")
}

fn deployment_info(provider: &str) -> ProviderInfo {
    ProviderInfo {
        provider: provider.to_owned(),
        env_var: None,
        source: "deployment".to_owned(),
        org_key: None,
        user_credential: None,
        user_credential_expired: None,
        org_credential: None,
        org_credential_expired: None,
        oauth: None,
        connect_with_mastra_account: None,
        server_key: None,
        custom: None,
    }
}

fn provider_info(input: &ProviderProjectionInput, model: &CatalogCandidate) -> ProviderInfo {
    let tenant = input.tenant_credentials.as_ref();
    let auth_provider = get_auth_provider_id(&model.provider);
    let record = |scope| {
        tenant.and_then(|records| {
            records
                .iter()
                .find(|record| record.scope == scope && record.provider == auth_provider)
        })
    };
    let user = record(CredentialScope::User);
    let org = record(CredentialScope::Org);
    let source = tenant.map_or_else(
        || local_source(input, model, auth_provider),
        |_| {
            tenant_source(
                user,
                org,
                input.server_gateway_key && model.provider == "mastra",
            )
        },
    );
    let flow = oauth_flow(&model.provider);
    ProviderInfo {
        provider: model.provider.clone(),
        env_var: model.api_key_env_var.clone(),
        source,
        org_key: tenant.map(|_| org.is_some()),
        user_credential: user
            .filter(|record| !record.credential_type.is_empty())
            .map(|record| record.credential_type.clone()),
        user_credential_expired: user.filter(|record| record.refresh_failed).map(|_| true),
        org_credential: org
            .filter(|record| !record.credential_type.is_empty())
            .map(|record| record.credential_type.clone()),
        org_credential_expired: org.filter(|record| record.refresh_failed).map(|_| true),
        oauth: flow.map(|mode| OAuthInfo {
            supported: true,
            modes: vec![mode.to_owned()],
        }),
        connect_with_mastra_account: (tenant.is_some()
            && input.connect_with_mastra_account
            && model.provider == "mastra"
            && !input.server_gateway_key)
            .then_some(true),
        server_key: (tenant.is_some() && input.server_gateway_key && model.provider == "mastra")
            .then_some(true),
        custom: None,
    }
}

fn local_source(
    input: &ProviderProjectionInput,
    model: &CatalogCandidate,
    auth_provider: &str,
) -> String {
    if input
        .local_credentials
        .logged_in_providers
        .iter()
        .any(|provider| provider == auth_provider)
    {
        "oauth".to_owned()
    } else if input
        .local_credentials
        .stored_api_key_providers
        .iter()
        .any(|provider| provider == &model.provider)
    {
        "stored".to_owned()
    } else if model.has_api_key
        || model.api_key_env_var.as_ref().is_some_and(|name| {
            !name.is_empty()
                && input.models.iter().any(|candidate| {
                    candidate.api_key_env_var.as_ref() == Some(name)
                        && candidate.environment_key_present
                })
        })
    {
        "env".to_owned()
    } else {
        "none".to_owned()
    }
}

fn tenant_source(
    user: Option<&CredentialDescriptor>,
    org: Option<&CredentialDescriptor>,
    server_gateway_key: bool,
) -> String {
    match user.map(|record| record.credential_type.as_str()) {
        Some("oauth") => "oauth-user".to_owned(),
        Some("api_key") => "stored-user".to_owned(),
        _ => match org.map(|record| record.credential_type.as_str()) {
            Some("oauth") => "oauth-org".to_owned(),
            Some("api_key") => "stored-org".to_owned(),
            _ if server_gateway_key => "deployment".to_owned(),
            _ => "none".to_owned(),
        },
    }
}

fn oauth_flow(provider: &str) -> Option<&'static str> {
    match provider {
        "anthropic" => Some("paste-code"),
        "openai" | "github-copilot" | "xai" => Some("device-code"),
        _ => None,
    }
}

fn custom_info(provider: &str) -> ProviderInfo {
    ProviderInfo {
        provider: provider.to_owned(),
        env_var: None,
        source: "none".to_owned(),
        org_key: None,
        user_credential: None,
        user_credential_expired: None,
        org_credential: None,
        org_credential_expired: None,
        oauth: None,
        connect_with_mastra_account: None,
        server_key: None,
        custom: Some(true),
    }
}

fn apply_custom_scope(tenant: bool, custom: &CustomProviderDescriptor, info: &mut ProviderInfo) {
    if !tenant {
        info.source = "stored".to_owned();
    } else if custom.scope == CredentialScope::User {
        info.user_credential = Some("api_key".to_owned());
        info.source = "stored-user".to_owned();
    } else {
        info.org_credential = Some("api_key".to_owned());
        info.org_key = Some(true);
        if info.source == "none" {
            info.source = "stored-org".to_owned();
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::{ProviderProjectionInput, project};

    #[test]
    fn provider_settings_match_original_receipts() {
        let inputs = include_str!("factory-provider-config-inputs.jsonl");
        let receipts = include_str!("factory-provider-config-original.jsonl");
        assert_eq!(inputs.lines().count(), receipts.lines().count());
        for (input, receipt) in inputs.lines().zip(receipts.lines()) {
            let input: ProviderProjectionInput =
                serde_json::from_str(input).expect("valid provider fixture");
            let expected: Value = serde_json::from_str(receipt).expect("valid installed receipt");
            let actual = project(&input).expect("catalog collation is available");
            assert_eq!(
                serde_json::to_value(actual).expect("provider descriptors serialize"),
                expected["providers"],
                "{}",
                expected["name"]
            );
        }
    }
}
