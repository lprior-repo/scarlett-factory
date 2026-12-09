//! GET (and HEAD) /agent-controller/:controllerId/workspace (`@mastra/server` route
//! `GET_AGENT_CONTROLLER_WORKSPACE_STATUS_ROUTE`, pinned
//! `agent-controller-iTmSe1qY.js:1674-1695`).
//!
//! The route resolves the controller, awaits `controller.init()`, then answers
//! `hasWorkspace` and `isReady` from the controller's workspace binding
//! (`@mastra/core` `agent-controller-uT4kW9LT.js:8057-8067`): a workspace is
//! configured when the binding exists, and it is ready when the binding is a
//! dynamic factory or a static workspace whose status is `ready`.
//!
//! This module reads configuration only. It performs no filesystem or database
//! write, discloses no path or secret, and runs no command: readiness is an
//! already-resolved input, so the registered controllers and the `init()`
//! outcome are supplied by the host that owns them.

use std::collections::HashMap;

use axum::{
    extract::Request,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{native_json, plain_loopback_request};
use crate::units::hono_decode_component;

pub(in super::super) const DEFAULT_FAILURE: &str = "error reading controller workspace status";

/// The status of a static workspace, as `@mastra/core` `Workspace` tracks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum WorkspaceStatus {
    Pending,
    Initializing,
    Ready,
    Error,
    Destroying,
    Destroyed,
}

/// How a controller's workspace is configured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum WorkspaceBinding {
    /// No workspace: sessions run without one.
    Unconfigured,
    /// A dynamic factory, resolved per session; it has no controller-level readiness state.
    Factory,
    /// A static workspace with its own lifecycle status.
    Static(WorkspaceStatus),
}

impl WorkspaceBinding {
    /// `hasWorkspace()`: any binding other than absent.
    pub(in super::super) fn has_workspace(self) -> bool {
        self != Self::Unconfigured
    }

    /// `isWorkspaceReady()`: a factory is always ready; a static workspace only in `ready`.
    pub(in super::super) fn is_ready(self) -> bool {
        match self {
            Self::Factory => true,
            Self::Static(status) => status == WorkspaceStatus::Ready,
            Self::Unconfigured => false,
        }
    }
}

/// One registered controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Controller {
    pub(in super::super) workspace: WorkspaceBinding,
}

/// The controllers the host registered, keyed by id.
pub(in super::super) type Controllers = HashMap<String, Controller>;

/// The outcome of `controller.init()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in super::super) enum Init {
    Complete,
    /// `init()` rejected: `message` is `None` when the thrown value was not an `Error`, and
    /// `status` is the HTTP status the value carried, or `None` for the default 500.
    Failed {
        message: Option<String>,
        status: Option<u16>,
    },
}

/// Status and JSON body for `controller_id`, the path parameter already decoded.
pub(in super::super) fn response(
    controllers: &Controllers,
    controller_id: &str,
    init: &Init,
) -> (StatusCode, Value) {
    let Some(controller) = controllers.get(controller_id) else {
        return not_found(controller_id);
    };
    match init {
        Init::Complete => (
            StatusCode::OK,
            json!({
                "hasWorkspace":controller.workspace.has_workspace(),
                "isReady":controller.workspace.is_ready()
            }),
        ),
        Init::Failed { message, status } => (
            status
                .and_then(|code| StatusCode::from_u16(code).ok())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            json!({"error":message.clone().unwrap_or_else(|| DEFAULT_FAILURE.to_owned())}),
        ),
    }
}

fn not_found(controller_id: &str) -> (StatusCode, Value) {
    (
        StatusCode::NOT_FOUND,
        json!({"error":format!("agent controller \"{controller_id}\" not found")}),
    )
}

/// The route's controller id, once the path is exactly the route. An empty id is not the
/// route: the adapter's router does not match it, so it never reaches the handler.
pub(in super::super) fn route_controller(path: &str) -> Option<&str> {
    match path.split('/').collect::<Vec<_>>().as_slice() {
        ["", "api", "agent-controller", controller, "workspace"] => {
            (!controller.is_empty()).then_some(*controller)
        }
        _ => None,
    }
}

/// Whether `method` reaches the route: GET, and HEAD, which the adapter answers with the
/// GET status and no body. Every other method never reaches the handler.
pub(in super::super) fn route_method(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD)
}

/// Answer the request when it is this route, or `None` when it is not and the caller must
/// answer it its own way. `init` is the host's resolved `controller.init()` outcome.
pub(in super::super) fn try_handle(
    controllers: &Controllers,
    init: &Init,
    request: Request,
) -> Option<Response> {
    let controller = route_controller(request.uri().path())?;
    if !route_method(request.method()) {
        return None;
    }
    let headers = request.headers().clone();
    if !plain_loopback_request(&request) {
        return Some(native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        ));
    }
    let (status, body) = response(controllers, &hono_decode_component(controller), init);
    let answer = native_json(status, body, &headers);
    Some(if *request.method() == Method::HEAD {
        answer.map(|_| axum::body::Body::empty())
    } else {
        answer
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(bytes: &[u8]) -> Vec<Value> {
        let fixture: Value = serde_json::from_slice(bytes).expect("fixture parses");
        fixture["rows"].as_array().expect("rows").clone()
    }

    const ROUTE: &[u8] = include_bytes!("factory-controller-workspace-glm-route-original.json");
    const HTTP: &[u8] = include_bytes!("factory-controller-workspace-glm-http-original.json");

    fn controllers(workspace: WorkspaceBinding) -> Controllers {
        HashMap::from([("code".to_owned(), Controller { workspace })])
    }

    #[test]
    fn status_matches_pinned_route_for_every_binding() {
        let rows = rows(ROUTE);
        let bindings = [
            ("factory_binding", WorkspaceBinding::Factory),
            ("unconfigured", WorkspaceBinding::Unconfigured),
            (
                "static_pending",
                WorkspaceBinding::Static(WorkspaceStatus::Pending),
            ),
            (
                "static_ready",
                WorkspaceBinding::Static(WorkspaceStatus::Ready),
            ),
            (
                "static_error",
                WorkspaceBinding::Static(WorkspaceStatus::Error),
            ),
            (
                "static_initializing",
                WorkspaceBinding::Static(WorkspaceStatus::Initializing),
            ),
            (
                "static_destroying",
                WorkspaceBinding::Static(WorkspaceStatus::Destroying),
            ),
            (
                "static_destroyed",
                WorkspaceBinding::Static(WorkspaceStatus::Destroyed),
            ),
        ];
        for (name, binding) in bindings {
            let row = rows
                .iter()
                .find(|row| row["name"] == name)
                .expect("captured case");
            let (status, body) = response(&controllers(binding), "code", &Init::Complete);
            assert_eq!(
                u64::from(status.as_u16()),
                row["status"].as_u64().expect("status"),
                "{name}"
            );
            assert_eq!(body, row["body"], "{name}");
        }
    }

    #[test]
    fn failures_match_pinned_route() {
        let rows = rows(ROUTE);
        let cases = [
            (
                "init_rejects",
                "code",
                Init::Failed {
                    message: Some("storage down".to_owned()),
                    status: None,
                },
            ),
            (
                "init_rejects_plain",
                "code",
                Init::Failed {
                    message: None,
                    status: None,
                },
            ),
            (
                "init_rejects_with_status",
                "code",
                Init::Failed {
                    message: Some("gone".to_owned()),
                    status: Some(410),
                },
            ),
            ("missing_controller", "missing", Init::Complete),
            ("empty_controller_id", "", Init::Complete),
        ];
        for (name, id, init) in cases {
            let row = rows
                .iter()
                .find(|row| row["name"] == name)
                .expect("captured case");
            let (status, body) = response(&controllers(WorkspaceBinding::Factory), id, &init);
            assert_eq!(
                u64::from(status.as_u16()),
                row["status"].as_u64().expect("status"),
                "{name}"
            );
            assert_eq!(body, row["body"], "{name}");
        }
    }

    fn request(method: Method, path: &str) -> Request {
        Request::builder()
            .method(method)
            .uri(path)
            .header("host", "127.0.0.1:4127")
            .body(axum::body::Body::empty())
            .expect("request builds")
    }

    /// Every live request against the shipped app. A request that reaches the route gets the
    /// route's status and body (HEAD with no body). A request the route does not own is left to
    /// the caller, which the shipped app answers without the route's JSON body.
    #[tokio::test]
    async fn live_requests_match_the_shipped_app() {
        let rows = rows(HTTP);
        for row in rows {
            let name = row["name"].as_str().expect("name");
            let path = row["path"].as_str().expect("path");
            let method = Method::from_bytes(row["method"].as_str().expect("method").as_bytes())
                .expect("method");
            let status = row["status"].as_u64().expect("status");
            let body = &row["body"];
            let answer = try_handle(
                &controllers(WorkspaceBinding::Factory),
                &Init::Complete,
                request(method.clone(), path),
            );
            let Some(answer) = answer else {
                assert_ne!(body, &json!({"hasWorkspace":true,"isReady":true}), "{name}");
                continue;
            };
            assert_eq!(u64::from(answer.status().as_u16()), status, "{name}");
            if method == Method::HEAD {
                assert_eq!(body, &Value::from(""), "{name}");
                continue;
            }
            let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX)
                .await
                .expect("body reads");
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).expect("body parses"),
                *body,
                "{name}"
            );
        }
    }

    #[test]
    fn no_answer_discloses_a_path_or_secret() {
        let secret_like = [
            "postgres://",
            "sk-",
            "/home/",
            "API_KEY",
            "PASSWORD",
            "token",
        ];
        let bindings = [
            WorkspaceBinding::Unconfigured,
            WorkspaceBinding::Factory,
            WorkspaceBinding::Static(WorkspaceStatus::Ready),
        ];
        let inits = [
            Init::Complete,
            Init::Failed {
                message: None,
                status: None,
            },
        ];
        for binding in bindings {
            for init in &inits {
                for id in ["code", "missing", ""] {
                    let (_, body) = response(&controllers(binding), id, init);
                    let text = body.to_string();
                    assert!(
                        secret_like.iter().all(|needle| !text.contains(needle)),
                        "{body}"
                    );
                }
            }
        }
    }
}
