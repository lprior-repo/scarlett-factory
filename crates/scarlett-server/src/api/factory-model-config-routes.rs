use axum::{
    Router,
    routing::{any, put},
};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/web/config/custom-providers",
            any(factory_catalog_routes::custom_providers).post(factory_custom_providers::save),
        )
        .route(
            "/web/config/custom-providers/{id}",
            any(factory_route_registry::fallback)
                .delete(factory_custom_providers::remove)
                .post(factory_custom_providers::check),
        )
        .route(
            "/web/config/providers/{provider}/oauth/start",
            any(factory_route_registry::fallback).post(factory_oauth_routes::start),
        )
        .route(
            "/web/config/providers/{provider}/oauth/session/{session_id}",
            any(factory_route_registry::fallback).delete(factory_oauth_routes::cancel_session),
        )
        .route(
            "/web/config/providers/{provider}/oauth/complete",
            any(factory_route_registry::fallback).post(factory_oauth_routes::complete),
        )
        .route(
            "/web/config/providers/{provider}/oauth/poll",
            any(factory_route_registry::fallback).post(factory_oauth_routes::poll),
        )
        .route(
            "/web/config/providers/{provider}/oauth",
            any(factory_route_registry::fallback).delete(factory_oauth_routes::delete_oauth),
        )
        .route(
            "/web/config/default-model",
            any(factory_model_preferences::handle),
        )
        .route(
            "/web/config/om",
            axum::routing::get(factory_om_observe_attachments::get),
        )
        .route(
            "/web/config/om/observe-attachments",
            put(factory_om_observe_attachments::put_observe_attachments),
        )
        .route(
            "/web/config/om/thresholds",
            put(factory_om_observe_attachments::put_thresholds),
        )
        .route(
            "/web/config/om/{role}/model",
            put(factory_om_observe_attachments::put_model),
        )
        .route("/web/config/models", any(factory_models_route::models))
        .route(
            "/web/config/model-packs",
            any(factory_model_preferences::handle),
        )
        .route(
            "/web/config/providers",
            any(factory_provider_listing::providers),
        )
        .route(
            "/web/config/providers/{provider}/key",
            any(factory_web_provider_key::handle),
        )
}
