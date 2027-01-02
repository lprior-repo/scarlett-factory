use axum::{
    Router,
    routing::{any, get},
};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route("/health", any(health_or_original))
        .route("/ready", get(readiness))
        .route("/web/config/features", any(features_or_original))
}
