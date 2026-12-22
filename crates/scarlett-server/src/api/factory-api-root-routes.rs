use axum::{Router, routing::any};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new().route("/api", any(factory_api_root::handle))
}
