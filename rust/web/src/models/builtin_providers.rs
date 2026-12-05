use dioxus::prelude::*;
use serde::Deserialize;

use std::rc::Rc;

/// `orgKeyAdmin` is optional and explicitly false for non-admin members.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProvidersConfig {
    #[serde(default, deserialize_with = "deserialize_providers")]
    pub providers: Rc<[BuiltInProvider]>,
    pub org_key_admin: Option<bool>,
}

fn deserialize_providers<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Rc<[BuiltInProvider]>, D::Error> {
    Vec::deserialize(deserializer).map(Vec::into)
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct BuiltInProvider {
    provider: String,
    source: String,
    #[serde(default)]
    org_credential: Option<Credential>,
    #[serde(default)]
    user_credential: Option<Credential>,
    #[serde(default)]
    org_credential_expired: bool,
    #[serde(default)]
    user_credential_expired: bool,
    #[serde(default)]
    custom: bool,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Credential {
    ApiKey,
    Oauth,
}

struct ProviderStatus {
    label: &'static str,
    description: &'static str,
    expired: bool,
}

impl BuiltInProvider {
    fn status(&self, personal: bool) -> Option<ProviderStatus> {
        if personal {
            let credential = self.user_credential.or(match self.source.as_str() {
                "stored" | "stored-user" => Some(Credential::ApiKey),
                "oauth" | "oauth-user" => Some(Credential::Oauth),
                _ => None,
            });
            if let Some(credential) = credential {
                let expired = self.user_credential_expired;
                return Some(credential_status(credential, expired));
            }
        } else {
            let credential = self.org_credential.or(match self.source.as_str() {
                "stored-org" => Some(Credential::ApiKey),
                "oauth-org" => Some(Credential::Oauth),
                _ => None,
            });
            if let Some(credential) = credential {
                let expired = self.org_credential_expired;
                return Some(credential_status(credential, expired));
            }
        }

        match self.source.as_str() {
            "env" => Some(ProviderStatus {
                label: "From env",
                description: "Read from the server environment",
                expired: false,
            }),
            "deployment" => Some(ProviderStatus {
                label: "From deployment",
                description: "Provided by the deployment",
                expired: false,
            }),
            _ => None,
        }
    }
}

fn credential_status(credential: Credential, expired: bool) -> ProviderStatus {
    if expired {
        return ProviderStatus {
            label: "Sign-in expired",
            description: "Could not renew this sign-in. Sign in again to keep using it.",
            expired: true,
        };
    }
    match credential {
        Credential::ApiKey => ProviderStatus {
            label: "Key saved",
            description: "An API key is saved",
            expired: false,
        },
        Credential::Oauth => ProviderStatus {
            label: "Signed in",
            description: "Signed in with a provider account",
            expired: false,
        },
    }
}

fn display_name(id: &str) -> String {
    match id {
        "github-copilot" => String::from("GitHub Copilot"),
        "kimi-code-plan-cn" => String::from("Kimi"),
        "mastra" => String::from("Mastra Gateway"),
        "openai" | "openai-codex" => String::from("OpenAI"),
        "xai" => String::from("xAI"),
        _ => {
            let mut name = String::with_capacity(id.len());
            for (index, part) in id.split('-').enumerate() {
                if index > 0 {
                    name.push(' ');
                }
                let mut chars = part.chars();
                if let Some(first) = chars.next() {
                    name.extend(first.to_uppercase());
                    name.push_str(chars.as_str());
                }
            }
            name
        }
    }
}

#[component]
pub(super) fn BuiltInProviders(providers: Rc<[BuiltInProvider]>, personal: bool) -> Element {
    let mut connected = providers
        .iter()
        .filter(|provider| !provider.custom)
        .filter_map(|provider| Some((&provider.provider, provider.status(personal)?)))
        .collect::<Vec<_>>();
    connected.sort_unstable_by_key(|(id, _)| *id);

    rsx! {
        section { class: "custom-providers", aria_label: "Built-in providers",
            h2 { "Providers" }
            if connected.is_empty() {
                p { class: "muted", "No built-in providers connected." }
            } else {
                ul { class: "provider-list",
                    for (id, status) in connected {
                        li { key: "{id}",
                            h3 { "{display_name(id)}" }
                            p { class: if status.expired { "error" } else { "muted" }, title: "{status.description}", "{status.label}" }
                        }
                    }
                }
            }
        }
    }
}
