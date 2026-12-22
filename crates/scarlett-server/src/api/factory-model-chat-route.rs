#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(super) enum ChatRouteEvidence {
    BuiltinModel,
    ScopedCustom { callable: bool },
    FleetChat,
    FleetSol,
    FleetCustom { callable: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ControllerChatRoute {
    OpenAi,
    Anthropic,
    ScopedCustom,
    FleetChat,
    FleetSol,
    FleetCustom,
}

pub(super) const UNSUPPORTED_ROUTE_REASON: &str =
    "This model does not have a verified controller chat route yet.";
pub(super) const INVALID_CUSTOM_ROUTE_REASON: &str =
    "The scoped custom provider route is unavailable or invalid.";

pub(super) fn resolve_chat_route(
    provider: &str,
    model: &str,
    evidence: ChatRouteEvidence,
) -> Result<ControllerChatRoute, &'static str> {
    if model.is_empty() {
        return Err(UNSUPPORTED_ROUTE_REASON);
    }
    match evidence {
        ChatRouteEvidence::BuiltinModel => match provider {
            "openai" => Ok(ControllerChatRoute::OpenAi),
            "anthropic" => Ok(ControllerChatRoute::Anthropic),
            _ => Err(UNSUPPORTED_ROUTE_REASON),
        },
        ChatRouteEvidence::ScopedCustom { callable: true } => Ok(ControllerChatRoute::ScopedCustom),
        ChatRouteEvidence::FleetCustom { callable: true } => Ok(ControllerChatRoute::FleetCustom),
        ChatRouteEvidence::ScopedCustom { callable: false }
        | ChatRouteEvidence::FleetCustom { callable: false } => Err(INVALID_CUSTOM_ROUTE_REASON),
        ChatRouteEvidence::FleetChat if provider == "ai-deals" => {
            Ok(ControllerChatRoute::FleetChat)
        }
        ChatRouteEvidence::FleetSol if provider == "openai-codex" && model == "gpt-6.2-sol" => {
            Ok(ControllerChatRoute::FleetSol)
        }
        ChatRouteEvidence::FleetChat | ChatRouteEvidence::FleetSol => {
            Err(UNSUPPORTED_ROUTE_REASON)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ChatRouteEvidence as Evidence, ControllerChatRoute as Route, INVALID_CUSTOM_ROUTE_REASON,
        UNSUPPORTED_ROUTE_REASON, resolve_chat_route,
    };

    #[test]
    fn controller_routes_require_dispatch_evidence_not_wire_compatibility() {
        assert_eq!(
            resolve_chat_route("openai", "gpt-test", Evidence::BuiltinModel),
            Ok(Route::OpenAi)
        );
        assert_eq!(
            resolve_chat_route("anthropic", "claude-test", Evidence::BuiltinModel),
            Ok(Route::Anthropic)
        );
        assert_eq!(
            resolve_chat_route("google", "gemini-test", Evidence::BuiltinModel),
            Err(UNSUPPORTED_ROUTE_REASON)
        );
        assert_eq!(
            resolve_chat_route("opencode", "gemini-test", Evidence::BuiltinModel),
            Err(UNSUPPORTED_ROUTE_REASON)
        );
        assert_eq!(
            resolve_chat_route("opencode", "gpt-test", Evidence::BuiltinModel),
            Err(UNSUPPORTED_ROUTE_REASON)
        );
    }

    #[test]
    fn scoped_custom_and_routed_fleet_paths_require_explicit_valid_evidence() {
        assert_eq!(
            resolve_chat_route(
                "my-provider",
                "model-a",
                Evidence::ScopedCustom { callable: true }
            ),
            Ok(Route::ScopedCustom)
        );
        assert_eq!(
            resolve_chat_route(
                "my-provider",
                "model-a",
                Evidence::ScopedCustom { callable: false }
            ),
            Err(INVALID_CUSTOM_ROUTE_REASON)
        );
        assert_eq!(
            resolve_chat_route("ai-deals", "gpt-test", Evidence::FleetChat),
            Ok(Route::FleetChat)
        );
        assert_eq!(
            resolve_chat_route(
                "custom-fleet",
                "model-a",
                Evidence::FleetCustom { callable: true }
            ),
            Ok(Route::FleetCustom)
        );
        assert_eq!(
            resolve_chat_route("openai-codex", "gpt-6.2-sol", Evidence::FleetSol),
            Ok(Route::FleetSol)
        );
        assert_eq!(
            resolve_chat_route("local", "gpt-test", Evidence::FleetSol),
            Err(UNSUPPORTED_ROUTE_REASON)
        );
        assert_eq!(
            resolve_chat_route("other", "model-a", Evidence::FleetChat),
            Err(UNSUPPORTED_ROUTE_REASON)
        );
    }

    #[test]
    fn native_catalog_route_evidence_does_not_claim_fleet_only_ids() {
        assert_eq!(
            resolve_chat_route("ai-deals", "auto", Evidence::BuiltinModel),
            Err(UNSUPPORTED_ROUTE_REASON)
        );
        assert_eq!(
            resolve_chat_route("openai-codex", "gpt-6.2-sol", Evidence::BuiltinModel),
            Err(UNSUPPORTED_ROUTE_REASON)
        );
        assert_eq!(
            resolve_chat_route("ai-deals", "auto", Evidence::FleetChat),
            Ok(Route::FleetChat)
        );
        assert_eq!(
            resolve_chat_route("openai-codex", "gpt-6.2-sol", Evidence::FleetSol),
            Ok(Route::FleetSol)
        );
    }

    #[test]
    fn empty_models_never_resolve_to_a_controller_route() {
        assert_eq!(
            resolve_chat_route("openai", "", Evidence::BuiltinModel),
            Err(UNSUPPORTED_ROUTE_REASON)
        );
    }
}
