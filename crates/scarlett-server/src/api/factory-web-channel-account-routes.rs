use axum::{Router, routing::any};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new().route("/web/channel-accounts", any(integration_status_or_original))
}
