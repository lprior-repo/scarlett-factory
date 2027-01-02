use axum::{
    Router,
    routing::{any, put},
};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/web/config/custom-providers",
            any(catalog_routes::custom_providers).post(custom_providers::save),
        )
        .route(
            "/web/config/custom-providers/{id}",
            any(route_registry_api::fallback)
                .delete(custom_providers::remove)
                .post(custom_providers::check),
        )
        .route(
            "/web/config/providers/{provider}/oauth/start",
            any(route_registry_api::fallback).post(oauth_routes::start),
        )
        .route(
            "/web/config/providers/{provider}/oauth/session/{session_id}",
            any(route_registry_api::fallback).delete(oauth_routes::cancel_session),
        )
        .route(
            "/web/config/providers/{provider}/oauth/complete",
            any(route_registry_api::fallback).post(oauth_routes::complete),
        )
        .route(
            "/web/config/providers/{provider}/oauth/poll",
            any(route_registry_api::fallback).post(oauth_routes::poll),
        )
        .route(
            "/web/config/providers/{provider}/oauth",
            any(route_registry_api::fallback).delete(oauth_routes::delete_oauth),
        )
        .route(
            "/web/config/default-model",
            any(model_preferences::handle),
        )
        .route(
            "/web/config/om",
            axum::routing::get(om_observe_attachments::get),
        )
        .route(
            "/web/config/om/observe-attachments",
            put(om_observe_attachments::put_observe_attachments),
        )
        .route(
            "/web/config/om/thresholds",
            put(om_observe_attachments::put_thresholds),
        )
        .route(
            "/web/config/om/{role}/model",
            put(om_observe_attachments::put_model),
        )
        .route("/web/config/models", any(models_route::models))
        .route(
            "/web/config/model-packs",
            any(model_preferences::handle),
        )
        .route(
            "/web/config/providers",
            any(provider_listing::providers),
        )
        .route(
            "/web/config/providers/{provider}/key",
            any(web_provider_key::handle),
        )
}
