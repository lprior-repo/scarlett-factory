use std::collections::HashMap;

use axum::Router;
use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::get;

use crate::original::{self, Original};

mod scarlett_health;

fn sent_to_original(unit: &str) -> bool {
    std::env::var(format!("RUST_ANYTHING_UNIT_{unit}")).is_ok_and(|v| v == "original")
}

pub fn router() -> Router<Original> {
    Router::new()
        .route(
            "/health",
            get(route_0).options(route_1).fallback(original::proxy),
        )
        .fallback(original::proxy)
}

async fn route_0(State(original): State<Original>, req: Request) -> Response {
    if sent_to_original("SCARLETT_HEALTH") {
        return original::proxy(State(original), req).await;
    }
    scarlett_health::handle("GET /health", HashMap::new(), req).await
}

async fn route_1(State(original): State<Original>, req: Request) -> Response {
    if sent_to_original("SCARLETT_HEALTH") {
        return original::proxy(State(original), req).await;
    }
    scarlett_health::handle("OPTIONS /health", HashMap::new(), req).await
}
