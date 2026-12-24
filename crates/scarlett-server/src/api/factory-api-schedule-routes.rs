use axum::{Router, routing::any};

use super::*;

pub(super) fn system_router() -> Router<Original> {
    Router::new()
        .route(
            "/api/system/api-schema",
            any(factory_scarlett_api_schedules::handle),
        )
        .route(
            "/api/system/packages",
            any(factory_scarlett_api_schedules::handle),
        )
}

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/api/background-tasks",
            any(factory_scarlett_api_schedules::handle),
        )
        .route(
            "/api/background-tasks/{*background_task_path}",
            any(factory_scarlett_api_schedules::handle),
        )
        .route(
            "/api/schedules",
            any(factory_scarlett_api_schedules::handle),
        )
        .route(
            "/api/schedules/{*schedule_path}",
            any(factory_scarlett_api_schedules::handle),
        )
}
