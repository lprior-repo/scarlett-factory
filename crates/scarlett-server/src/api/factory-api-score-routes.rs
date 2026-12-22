use axum::{Router, routing::any};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route("/api/scores", any(factory_scarlett_api_scores::handle))
        .route(
            "/api/scores/scorers",
            any(factory_scarlett_api_scores::handle),
        )
        .route(
            "/api/scores/scorers/{scorer_id}",
            any(factory_scarlett_api_scores::handle),
        )
        .route(
            "/api/scores/run/{run_id}",
            any(factory_scarlett_api_scores::handle),
        )
        .route(
            "/api/scores/scorer/{scorer_id}",
            any(factory_scarlett_api_scores::handle),
        )
        .route(
            "/api/scores/entity/{entity_type}/{entity_id}",
            any(factory_scarlett_api_scores::handle),
        )
}
