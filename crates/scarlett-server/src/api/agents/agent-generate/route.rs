use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::funded_http::CallFunding;
use scarlett_runtime::turn::models_dev;
use scarlett_runtime::turn::provider::WireRequest;
use scarlett_runtime::turn::rig_boundary::ChatProvider;
use scarlett_runtime::turn::rig_http::RigHttp;
use scarlett_runtime::turn::turn_wire::WireKind;
use serde_json::json;

use super::super::ProjectReads;
use super::super::custom_providers::{
    TurnProvider, TurnProviderError, reserved_id, turn_provider,
};
use super::{AgentProvider, native_json, provider, provider_transport_error};

/// Where one agent request is sent: a provider Scarlett knows, or an endpoint the
/// caller saved in Settings.
pub(super) enum Route {
    Builtin(AgentProvider),
    Custom(Box<TurnProvider>),
}

impl Route {
    /// `Ok(None)` means no usable provider has this name; callers own that reply.
    pub(super) async fn resolve(
        storage: &ProjectReads,
        owner: &str,
        name: &str,
        has_key_override: bool,
        headers: &HeaderMap,
    ) -> Result<Option<Self>, Response> {
        match name {
            "openai" => return Ok(Some(Self::Builtin(WireKind::OpenAi.into()))),
            "anthropic" => return Ok(Some(Self::Builtin(WireKind::Anthropic.into()))),
            _ => {}
        }
        if let Some(error) = provider::unsafe_gateway_override() {
            return Err(provider_transport_error(error, headers));
        }
        if let Some(chat) = ChatProvider::from_id(name) {
            let configured = has_key_override || models_dev::api_key(name).is_some();
            return Ok(configured.then_some(Self::Builtin(AgentProvider::Chat(chat))));
        }
        if reserved_id(name) {
            return Ok(None);
        }
        match turn_provider(storage, name, Some(owner)).await {
            Ok(custom) => Ok(Some(Self::Custom(Box::new(custom)))),
            Err(TurnProviderError::UnavailableScope | TurnProviderError::HostedUnsupported) => {
                Ok(None)
            }
            Err(TurnProviderError::Invalid) => Err(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":format!(
                    "The saved settings for provider \"{name}\" can't be used. Check its address and key in Settings."
                )}),
                headers,
            )),
            Err(TurnProviderError::Storage(error)) => {
                tracing::error!(%error, "custom model provider read failed");
                Err(native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Could not read the saved model provider"}),
                    headers,
                ))
            }
        }
    }

    pub(super) fn provider(&self) -> AgentProvider {
        match self {
            Self::Builtin(provider) => *provider,
            Self::Custom(_) => AgentProvider::Chat(ChatProvider::Custom),
        }
    }

    /// `None` means the built-in provider has no key.
    pub(super) fn http(
        &self,
        wire: &mut WireRequest,
        tenant: &str,
        policy: &str,
        funding: Option<CallFunding>,
    ) -> Option<Result<RigHttp, FactoryError>> {
        let http = match self {
            Self::Builtin(AgentProvider::Native(kind)) => {
                provider::provider_http_scoped(*kind, wire, tenant, policy)
            }
            Self::Builtin(AgentProvider::Chat(chat)) => {
                Some(provider::chat_http_scoped(*chat, wire, tenant, policy))
            }
            Self::Custom(custom) => Some(provider::custom_http_scoped(
                &custom.url,
                &custom.headers,
                wire,
                tenant,
                policy,
                &custom.pinned,
            )),
        }?;
        Some(http.map(|client| match funding {
            Some(funding) => client.with_funding(funding),
            None => client,
        }))
    }
}
