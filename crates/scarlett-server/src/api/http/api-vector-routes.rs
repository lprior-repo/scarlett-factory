use axum::{
    Router,
    routing::{get, post},
};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route("/api/vectors", get(vector::vectors))
        .route(
            "/api/vector/{vector_name}/create-index",
            post(vector::vector_post),
        )
        .route(
            "/api/vector/{vector_name}/upsert",
            post(vector::vector_post),
        )
        .route(
            "/api/vector/{vector_name}/query",
            post(vector::vector_post),
        )
        .route(
            "/api/vector/{vector_name}/indexes",
            get(vector::indexes),
        )
        .route(
            "/api/vector/{vector_name}/indexes/{index_name}",
            get(vector::describe)
                .delete(vector::delete_index),
        )
}
