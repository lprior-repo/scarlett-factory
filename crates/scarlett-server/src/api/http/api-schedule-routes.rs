use axum::{Router, routing::any};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/api/background-tasks",
            any(schedules::handle),
        )
        .route(
            "/api/background-tasks/{*background_task_path}",
            any(schedules::handle),
        )
        .route(
            "/api/schedules",
            any(schedules::handle),
        )
        .route(
            "/api/schedules/{*schedule_path}",
            any(schedules::handle),
        )
}
