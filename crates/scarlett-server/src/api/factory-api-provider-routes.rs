use axum::{Extension, Router, routing::any};

use super::*;

pub(super) fn router(
    provider_registry: factory_scarlett_api_providers::ProviderRegistryConfig,
) -> Router<Original> {
    Router::new()
        .route(
            "/api/embedders",
            any(factory_scarlett_api_providers::handle),
        )
        .route(
            "/api/processors",
            any(factory_scarlett_api_providers::handle),
        )
        .route(
            "/api/processors/{processor_id}/execute",
            any(factory_scarlett_api_providers::handle),
        )
        .route(
            "/api/processors/{processor_id}",
            any(factory_scarlett_api_providers::handle),
        )
        .route(
            "/api/processor-providers",
            any(factory_scarlett_api_providers::handle),
        )
        .route(
            "/api/processor-providers/{*rest}",
            any(factory_scarlett_api_providers::handle),
        )
        .route(
            "/api/tool-providers",
            any(factory_scarlett_api_providers::handle),
        )
        .route(
            "/api/tool-providers/{*rest}",
            any(factory_scarlett_api_providers::handle),
        )
        .layer(Extension(provider_registry))
}
