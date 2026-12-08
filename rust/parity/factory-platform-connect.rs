//! `GET /web/integrations/platform/connect-tools` and `.../connect-tools/tools` for a Factory
//! without Mastra Platform connect setup (`factory.js:200-206`, `integrations/platform/connect/routes.js:56-147`).
//!
//! The original always mounts both routes. Authentication runs first; then, when the Factory has
//! no Platform credentials or no `MASTRA_PROJECT_ID`, the 404 `connect_tools_off` body is native.
//! A configured Factory still proxies to the original, whose Platform client and tool resolution
//! are not ported yet.

use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::json;

use super::factory_request_auth::resolve_request_auth;
use super::native_json;
use crate::launch_environment;
use crate::original::{self, Original};

/// `MISSING_SETUP_MESSAGES` (`routes.js:10-13`).
const NO_CREDENTIALS_MESSAGE: &str = "This Factory has no Mastra Platform credentials. Set MASTRA_PLATFORM_SECRET_KEY or MASTRA_PLATFORM_ACCESS_TOKEN.";
const NO_PROJECT_ID_MESSAGE: &str =
    "This Factory has Mastra Platform credentials but no MASTRA_PROJECT_ID.";

pub(super) async fn handle(State(original): State<Original>, request: Request) -> Response {
    if request.method() != Method::GET {
        return original::proxy(State(original), request).await;
    }
    // A caller without a tenant is refused before the setup check.
    if resolve_request_auth(&request).is_err() {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "unauthorized" }),
            request.headers(),
        );
    }
    if let Some((reason, message)) = missing_setup() {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "connect_tools_off", "reason": reason, "message": message }),
            request.headers(),
        );
    }
    original::proxy(State(original), request).await
}

/// `platformConnectSetup()` (`factory.js:200-206`): the missing piece, or `None` when configured.
fn missing_setup() -> Option<(&'static str, &'static str)> {
    if !is_set("MASTRA_PLATFORM_ACCESS_TOKEN") && !is_set("MASTRA_PLATFORM_SECRET_KEY") {
        return Some(("no_credentials", NO_CREDENTIALS_MESSAGE));
    }
    if is_set("MASTRA_PROJECT_ID") {
        None
    } else {
        Some(("no_project_id", NO_PROJECT_ID_MESSAGE))
    }
}

/// `process.env.NAME?.trim()` is non-empty (`factory.js:177-178`).
fn is_set(name: &str) -> bool {
    launch_environment::var(name).is_some_and(|value| !value.trim().is_empty())
}
