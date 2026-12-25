use serde::Serialize;
use serde_json::{Value, };

use crate::auth::identity::FactoryAuthTenant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct WebOAuthProvider {
    pub flow: &'static str,
    pub subscription: &'static str,
}

pub fn web_oauth_provider(provider: &str) -> Option<WebOAuthProvider> {
    match provider {
        "anthropic" => Some(WebOAuthProvider {
            flow: "paste-code",
            subscription: "Claude Pro/Max",
        }),
        "openai" => Some(WebOAuthProvider {
            flow: "device-code",
            subscription: "ChatGPT Plus/Pro",
        }),
        "github-copilot" => Some(WebOAuthProvider {
            flow: "device-code",
            subscription: "GitHub Copilot",
        }),
        "xai" => Some(WebOAuthProvider {
            flow: "device-code",
            subscription: "SuperGrok/X Premium+",
        }),
        _ => None,
    }
}

const PROVIDER_DISPLAY_NAMES: &[(&str, &str)] = &[
    ("anthropic", "Anthropic"),
    ("github-copilot", "GitHub Copilot"),
    ("kimi-code-plan-cn", "Kimi"),
    ("openai", "OpenAI"),
    ("openai-codex", "OpenAI"),
    ("xai", "xAI"),
];

pub fn provider_display_name(provider: &str) -> String {
    if let Some((_, name)) = PROVIDER_DISPLAY_NAMES
        .iter()
        .find(|(id, _)| *id == provider)
    {
        return (*name).to_owned();
    }
    provider
        .split('-')
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    let mut upper = String::new();
                    upper.extend(first.to_uppercase());
                    upper.push_str(chars.as_str());
                    upper
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn get_credential_provider_id(provider_id: &str) -> &str {
    match provider_id {
        "openai" => "openai-codex",
        "kimi-code-plan-cn" => "kimi-for-coding",
        _ => provider_id,
    }
}

pub fn get_auth_provider_id(provider: &str) -> &str {
    get_credential_provider_id(provider)
}

pub fn credential_label(provider: &str, credential_type: &str) -> Option<String> {
    if credential_type == "api_key" {
        Some(format!("{} API key", provider_display_name(provider)))
    } else {
        web_oauth_provider(provider).map(|entry| entry.subscription.to_owned())
    }
}

pub fn tenant_org_id(org_id: Option<&str>, user_id: &str) -> String {
    if let Some(org_id) = org_id {
        return org_id.to_owned();
    }
    format!("user:{user_id}")
}

pub fn stored_scope_for(run_scope: &str) -> &'static str {
    if run_scope == "factory" {
        "org"
    } else {
        "user"
    }
}

pub fn run_scope_for(stored_scope: &str) -> &'static str {
    if stored_scope == "org" {
        "factory"
    } else {
        "user"
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CredentialContext {
    Local,
    Tenant { org_id: String, user_id: String },
    Unauthorized,
    Unavailable { hint: Option<String> },
}

pub fn resolve_credential_context(
    tenant: Option<&FactoryAuthTenant>,
    auth_enabled: bool,
    storage_available: bool,
    hint: Option<String>,
) -> CredentialContext {
    let Some(tenant) = tenant else {
        return if auth_enabled {
            CredentialContext::Unauthorized
        } else {
            CredentialContext::Local
        };
    };
    if !storage_available {
        return CredentialContext::Unavailable { hint };
    }
    CredentialContext::Tenant {
        org_id: tenant_org_id(tenant.org_id.as_deref(), &tenant.user_id),
        user_id: tenant.user_id.clone(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CredentialRecord {
    pub provider: String,
    pub credential: Value,
}
