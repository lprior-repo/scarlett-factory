use axum::{Router, routing::{any, get}};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/api/observability/{*path}",
            any(factory_scarlett_api_observability::handle),
        )
        .route("/api/knowledge", any(factory_scarlett_api_knowledge::handle))
        .route(
            "/api/knowledge/{*path}",
            any(factory_scarlett_api_knowledge::handle),
        )
        .route("/api/logs", any(factory_scarlett_api_logs::handle))
        .route("/api/logs/transports", any(factory_scarlett_api_logs::handle))
        .route("/api/logs/{run_id}", any(factory_scarlett_api_logs::handle))
        .route("/api/datasets", any(factory_scarlett_api_datasets::handle))
        .route(
            "/api/datasets/{dataset_id}",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/items",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/items/{item_id}",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/items/batch",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/versions",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/items/{item_id}/history",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/items/{item_id}/versions/{version}",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/experiments",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/experiments/{experiment_id}",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/experiments/{experiment_id}/results",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/items/{item_id}/purge",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/experiments/{experiment_id}/finalize",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/experiments/{experiment_id}/results/{result_id}",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/experiments/{experiment_id}/items/{item_id}/run",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/generate-items",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/compare",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/datasets/cluster-failures",
            any(factory_scarlett_api_datasets::handle),
        )
        .route("/api/experiments", any(factory_scarlett_api_datasets::handle))
        .route("/api/factory/fleet/status", get(factory_fleet_status::handle))
        .route(
            "/api/experiments/review-summary",
            any(factory_scarlett_api_datasets::handle),
        )
        .route(
            "/api/experiments/{experiment_id}",
            any(factory_scarlett_api_datasets::handle),
        )
}
