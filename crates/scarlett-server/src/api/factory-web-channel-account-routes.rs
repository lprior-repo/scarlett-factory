use axum::{Router, routing::any};

use super::*;

#[path = "factory-web-channel-account-handler.rs"]
mod handler;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route("/web/channel-accounts", any(handler::channel_accounts))
        .route(
            "/web/channel-accounts/default-factory",
            any(handler::default_factory),
        )
        .route("/web/slack/status", any(handler::status))
        .route("/connect/slack", any(handler::connect))
        .route("/connect/slack/oidc/start", any(handler::oidc_start))
        .route(
            "/connect/slack/oidc/callback",
            any(handler::oidc_callback),
        )
}
