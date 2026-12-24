use axum::{
    Router,
    routing::{get, post},
};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route("/api/vectors", get(factory_scarlett_api_vector::vectors))
        .route(
            "/api/vector/{vector_name}/create-index",
            post(factory_scarlett_api_vector::vector_post),
        )
        .route(
            "/api/vector/{vector_name}/upsert",
            post(factory_scarlett_api_vector::vector_post),
        )
        .route(
            "/api/vector/{vector_name}/query",
            post(factory_scarlett_api_vector::vector_post),
        )
        .route(
            "/api/vector/{vector_name}/indexes",
            get(factory_scarlett_api_vector::indexes),
        )
        .route(
            "/api/vector/{vector_name}/indexes/{index_name}",
            get(factory_scarlett_api_vector::describe)
                .delete(factory_scarlett_api_vector::delete_index),
        )
}
