//! Native static AgentController discovery endpoints.
//!
//! Scarlett's Factory fixes the controller id to `code` and constructs it with
//! `modes: false` (`@mastra/factory/dist/factory.js:164,1132`). Code SDK maps
//! this setting to its single built-in Build mode (`@mastra/code-sdk/dist/index.js:943`,
//! `agents/modes/build.js:3-4`); the HTTP list handler serializes configured
//! modes (`agent-controller-iTmSe1qY.js:1290-1316`).
//!
//! Runtime boundaries intentionally stay proxied: session create/restore and
//! session read/state operations call the live controller at
//! `agent-controller-iTmSe1qY.js:600-767,1208-1288`; messages, steering,
//! approval, and thread mutation use its event/session objects at
//! `916-1206,1336-1614`; goal/resource/permissions use the live session and
//! thread-state stores at `1698-1978`; models/workspace inspect initialized
//! controller/provider/sandbox state at `1646-1696`. None can be reproduced
//! from Scarlett's Rust storage without implementing that runtime.

use axum::{
    extract::{Request, State},
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::json;

use super::{Original, local_mutation_request, native_json, original, plain_loopback_request};

/// Handles controller discovery routes whose responses are fixed by Scarlett's
/// code-defined Factory configuration. All stateful controller endpoints remain
/// on the original proxy until the Rust runtime owns equivalent session state.
pub(super) async fn handle(State(original_state): State<Original>, request: Request) -> Response {
    let static_route = matches!(
        (request.method(), request.uri().path()),
        (&Method::GET, "/api/agent-controller")
            | (&Method::GET, "/api/agent-controller/code/modes")
    );
    if !static_route {
        return original::proxy(State(original_state), request).await;
    }
    if !plain_loopback_request(&request) && !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "unauthorized" }),
            request.headers(),
        );
    }
    let body = if request.uri().path() == "/api/agent-controller" {
        json!({ "agentControllers": [{ "id": "code" }] })
    } else {
        json!({ "modes": [{ "id": "build", "name": "Build" }] })
    };
    native_json(StatusCode::OK, body, request.headers())
}
