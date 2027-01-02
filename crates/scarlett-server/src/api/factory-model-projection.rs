use std::sync::LazyLock;

use icu_collator::{Collator, CollatorBorrowed};
use icu_locale::locale;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;

use super::factory_model_reasoning::ReasoningRegistry;

#[derive(Debug, Error, PartialEq, Eq)]
pub(super) enum ProjectionError {
    #[error("the en-US catalog collation data could not be loaded")]
    Collation,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct ProjectionInput {
    pub(super) models: Vec<CatalogModel>,
    pub(super) provider_access: Vec<ProviderAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) tenant_credentials: Option<Vec<TenantCredentialGrant>>,
    #[serde(default)]
    pub(super) custom_providers: Vec<CustomProviderModels>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct CatalogModel {
    pub(super) id: Option<String>,
    pub(super) provider: String,
    #[serde(rename = "modelName")]
    pub(super) model_name: Option<String>,
    #[serde(rename = "releaseDate")]
    pub(super) release_date: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct ProviderAccess {
    pub(super) provider: String,
    pub(super) access: AccessLevel,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub(super) enum AccessLevel {
    Level(AccessName),
    Denied(bool),
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum AccessName {
    Apikey,
    Oauth,
}

impl AccessLevel {
    fn is_oauth(self) -> bool {
        matches!(self, Self::Level(AccessName::Oauth))
    }

    fn is_available(self) -> bool {
        matches!(self, Self::Level(_))
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum CredentialKind {
    ApiKey,
    Oauth,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CredentialScope {
    User,
    Org,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct TenantCredentialGrant {
    pub(super) provider: String,
    pub(super) scope: CredentialScope,
    pub(super) kind: CredentialKind,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct CustomProviderModels {
    #[serde(rename = "providerId")]
    pub(super) provider_id: String,
    #[serde(rename = "userId")]
    pub(super) user_id: Option<String>,
    pub(super) models: Vec<String>,
    pub(super) callable: bool,
}

const CODEX_FAST_MODELS: [&str; 11] = [
    "gpt-6.2-sol",
    "gpt-6.2-astra",
    "gpt-6.1-sol",
    "gpt-6.1-terra",
    "gpt-6-astra",
    "gpt-6-sol",
    "gpt-6-luna",
    "gpt-5.6",
    "gpt-5.6-sol",
    "gpt-5.5",
    "gpt-5.4",
];

pub(super) fn project_catalog(
    input: ProjectionInput,
    reasoning: &ReasoningRegistry,
) -> Result<Vec<Value>, ProjectionError> {
    let collator = collation()?;
    let codex_oauth =
        access_for(&input.provider_access, "openai").is_some_and(AccessLevel::is_oauth);
    let mut catalog = Vec::new();
    for model in &input.models {
        append_builtin_models(&mut catalog, model, &input, codex_oauth, reasoning);
    }
    append_custom_models(&mut catalog, &input);
    catalog.sort_by(|left, right| {
        let left_provider = string_field(left, "provider");
        let right_provider = string_field(right, "provider");
        if left_provider == right_provider {
            collator.compare(string_field(left, "id"), string_field(right, "id"))
        } else {
            collator.compare(left_provider, right_provider)
        }
    });
    Ok(catalog)
}

fn append_builtin_models(
    catalog: &mut Vec<Value>,
    model: &CatalogModel,
    input: &ProjectionInput,
    codex_oauth: bool,
    reasoning: &ReasoningRegistry,
) {
    let Some(id) = model.id.as_deref() else {
        return;
    };
    if !access_for(&input.provider_access, &model.provider).is_some_and(AccessLevel::is_available)
        || is_codex_fast_selection(id)
    {
        return;
    }
    let mut out = Map::new();
    out.insert("id".into(), Value::String(id.to_owned()));
    out.insert("provider".into(), Value::String(model.provider.clone()));
    insert_optional_string(&mut out, "modelName", model.model_name.as_deref());
    insert_optional_string(&mut out, "releaseDate", model.release_date.as_deref());
    out.insert("hasApiKey".into(), Value::Bool(true));
    add_chat_support(
        &mut out,
        &model.provider,
        id,
        super::factory_model_chat_route::ChatRouteEvidence::BuiltinModel,
    );
    if let Some(options) = reasoning.get_model_reasoning_options(id) {
        out.insert("reasoningOptions".into(), serde_json::json!(options));
    }
    add_tenant_credential(&mut out, input, &model.provider);
    let fast = (codex_oauth && is_codex_fast_model(id)).then(|| {
        let mut fast = out.clone();
        fast.insert("id".into(), Value::String(format!("{id}:fast")));
        let name = match model.model_name.as_deref() {
            Some(name) => name,
            None => "undefined",
        };
        fast.insert("modelName".into(), Value::String(format!("{name}:fast")));
        Value::Object(fast)
    });
    catalog.push(Value::Object(out));
    catalog.extend(fast);
}

fn append_custom_models(catalog: &mut Vec<Value>, input: &ProjectionInput) {
    let mut known = catalog
        .iter()
        .filter_map(|model| model.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect::<std::collections::HashSet<_>>();
    input.custom_providers.iter().for_each(|record| {
        record.models.iter().for_each(|model| {
            let id = format!("{}/{model}", record.provider_id);
            if !known.insert(id.clone()) {
                return;
            }
            let mut out = Map::new();
            out.insert("id".into(), Value::String(id));
            out.insert("provider".into(), Value::String(record.provider_id.clone()));
            out.insert("modelName".into(), Value::String(model.clone()));
            out.insert("hasApiKey".into(), Value::Bool(true));
            add_chat_support(
                &mut out,
                &record.provider_id,
                model,
                super::factory_model_chat_route::ChatRouteEvidence::ScopedCustom {
                    callable: record.callable,
                },
            );
            if input.tenant_credentials.is_some() {
                out.insert(
                    "credentialHolder".into(),
                    Value::String(
                        if record.user_id.is_none() {
                            "organization"
                        } else {
                            "personal"
                        }
                        .into(),
                    ),
                );
            }
            catalog.push(Value::Object(out));
        });
    });
}

fn add_chat_support(
    out: &mut Map<String, Value>,
    provider: &str,
    model: &str,
    evidence: super::factory_model_chat_route::ChatRouteEvidence,
) {
    match super::factory_model_chat_route::resolve_chat_route(provider, model, evidence) {
        Ok(_) => {
            out.insert("chatSupported".into(), Value::Bool(true));
        }
        Err(reason) => {
            out.insert("chatSupported".into(), Value::Bool(false));
            out.insert("chatSupportReason".into(), Value::String(reason.to_owned()));
        }
    }
}

fn access_for(access: &[ProviderAccess], provider: &str) -> Option<AccessLevel> {
    access
        .iter()
        .find(|entry| entry.provider == provider)
        .map(|entry| entry.access)
}

fn add_tenant_credential(out: &mut Map<String, Value>, input: &ProjectionInput, provider: &str) {
    let Some(grants) = input.tenant_credentials.as_deref() else {
        return;
    };
    if matches!(provider, "amazon-bedrock" | "google-vertex") {
        out.insert(
            "credentialHolder".into(),
            Value::String("deployment".into()),
        );
        return;
    }
    let Some(grant) = granting_tenant_record(grants, get_auth_provider_id(provider)) else {
        return;
    };
    if let Some(label) = credential_label(provider, grant.kind) {
        out.insert("credentialLabel".into(), Value::String(label));
    }
    out.insert(
        "credentialHolder".into(),
        Value::String(
            match grant.scope {
                CredentialScope::User => "personal",
                CredentialScope::Org => "organization",
            }
            .into(),
        ),
    );
}

fn granting_tenant_record<'a>(
    records: &'a [TenantCredentialGrant],
    auth_provider_id: &str,
) -> Option<&'a TenantCredentialGrant> {
    records
        .iter()
        .find(|record| record.scope == CredentialScope::User && record.provider == auth_provider_id)
        .or_else(|| {
            records.iter().find(|record| {
                record.scope == CredentialScope::Org && record.provider == auth_provider_id
            })
        })
}

pub(super) fn get_auth_provider_id(provider: &str) -> &str {
    match provider {
        "openai" => "openai-codex",
        "kimi-code-plan-cn" => "kimi-for-coding",
        _ => provider,
    }
}

fn credential_label(provider: &str, kind: CredentialKind) -> Option<String> {
    match kind {
        CredentialKind::ApiKey => Some(format!("{} API key", provider_display_name(provider))),
        CredentialKind::Oauth => oauth_subscription(provider).map(str::to_owned),
    }
}

fn oauth_subscription(provider: &str) -> Option<&'static str> {
    match provider {
        "anthropic" => Some("Claude Pro/Max"),
        "openai" => Some("ChatGPT Plus/Pro"),
        "github-copilot" => Some("GitHub Copilot"),
        "xai" => Some("SuperGrok/X Premium+"),
        _ => None,
    }
}

fn provider_display_name(provider: &str) -> String {
    match provider {
        "anthropic" => "Anthropic".into(),
        "github-copilot" => "GitHub Copilot".into(),
        "kimi-code-plan-cn" => "Kimi".into(),
        "openai" | "openai-codex" => "OpenAI".into(),
        "xai" => "xAI".into(),
        _ => provider
            .split('-')
            .map(capitalize_first)
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn capitalize_first(part: &str) -> String {
    let mut chars = part.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn is_codex_fast_selection(id: &str) -> bool {
    id.strip_prefix("openai/")
        .and_then(|model| model.strip_suffix(":fast"))
        .is_some_and(|model| !model.is_empty() && !model.contains(['/', ':']))
}

fn is_codex_fast_model(id: &str) -> bool {
    let Some(model) = id.strip_prefix("openai/") else {
        return false;
    };
    CODEX_FAST_MODELS.contains(&model)
}

fn string_field<'a>(value: &'a Value, field: &str) -> &'a str {
    match value.get(field).and_then(Value::as_str) {
        Some(field) => field,
        None => "",
    }
}

fn insert_optional_string(out: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        out.insert(key.into(), Value::String(value.into()));
    }
}

pub(super) fn collation() -> Result<&'static CollatorBorrowed<'static>, ProjectionError> {
    static COLLATOR: LazyLock<Option<CollatorBorrowed<'static>>> =
        LazyLock::new(
            || match Collator::try_new(locale!("en-US").into(), Default::default()) {
                Ok(collator) => Some(collator),
                Err(_) => None,
            },
        );
    COLLATOR.as_ref().ok_or(ProjectionError::Collation)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_builtin_models_project_an_explicit_chat_denial() {
        let input = ProjectionInput {
            models: vec![
                CatalogModel {
                    id: Some("google/gemini-test".into()),
                    provider: "google".into(),
                    model_name: Some("Gemini".into()),
                    release_date: None,
                },
                CatalogModel {
                    id: Some("opencode/o4-mini".into()),
                    provider: "opencode".into(),
                    model_name: Some("O4 Mini".into()),
                    release_date: None,
                },
            ],
            provider_access: vec![
                ProviderAccess {
                    provider: "google".into(),
                    access: AccessLevel::Level(AccessName::Apikey),
                },
                ProviderAccess {
                    provider: "opencode".into(),
                    access: AccessLevel::Level(AccessName::Oauth),
                },
            ],
            tenant_credentials: None,
            custom_providers: Vec::new(),
        };
        let registry = ReasoningRegistry::pinned().expect("extracted registry is valid");
        assert_eq!(
            project_catalog(input, &registry).expect("projection succeeds"),
            vec![
                serde_json::json!({
                    "id": "google/gemini-test",
                    "provider": "google",
                    "modelName": "Gemini",
                    "hasApiKey": true,
                    "chatSupported": false,
                    "chatSupportReason": super::super::factory_model_chat_route::UNSUPPORTED_ROUTE_REASON
                }),
                serde_json::json!({
                    "id": "opencode/o4-mini",
                    "provider": "opencode",
                    "modelName": "O4 Mini",
                    "hasApiKey": true,
                    "chatSupported": false,
                    "chatSupportReason": super::super::factory_model_chat_route::UNSUPPORTED_ROUTE_REASON
                })
            ]
        );
    }

    #[test]
    fn absent_tenant_grants_and_optional_model_fields_stay_absent() {
        let input = ProjectionInput {
            models: vec![CatalogModel {
                id: Some("anthropic/claude-test".into()),
                provider: "anthropic".into(),
                model_name: None,
                release_date: None,
            }],
            provider_access: vec![ProviderAccess {
                provider: "anthropic".into(),
                access: AccessLevel::Level(AccessName::Apikey),
            }],
            tenant_credentials: None,
            custom_providers: Vec::new(),
        };
        let registry = ReasoningRegistry::pinned().expect("extracted registry is valid");
        assert_eq!(
            project_catalog(input, &registry).expect("projection succeeds"),
            vec![serde_json::json!({
                "id": "anthropic/claude-test",
                "provider": "anthropic",
                "hasApiKey": true,
                "chatSupported": true
            })]
        );
    }
}
