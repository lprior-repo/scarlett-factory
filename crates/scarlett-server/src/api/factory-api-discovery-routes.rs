use axum::{Router, routing::any};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route("/api/agents", any(factory_scarlett_api_agents::list_agents))
}
