use axum::{Extension, Router, routing::any};

use super::*;

pub(super) fn router(
    provider_registry: providers::ProviderRegistryConfig,
) -> Router<Original> {
    Router::new()
        .route(
            "/api/embedders",
            any(providers::handle),
        )
        .route(
            "/api/processors",
            any(providers::handle),
        )
        .route(
            "/api/processors/{processor_id}/execute",
            any(providers::handle),
        )
        .route(
            "/api/processors/{processor_id}",
            any(providers::handle),
        )
        .route(
            "/api/processor-providers",
            any(providers::handle),
        )
        .route(
            "/api/processor-providers/{*rest}",
            any(providers::handle),
        )
        .route(
            "/api/tool-providers",
            any(providers::handle),
        )
        .route(
            "/api/tool-providers/{*rest}",
            any(providers::handle),
        )
        .layer(Extension(provider_registry))
}
