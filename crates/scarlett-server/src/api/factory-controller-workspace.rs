use std::io::ErrorKind;
use std::path::{Component, Path};

use axum::{
    extract::Request,
    http::{Method, StatusCode},
    response::Response,
};
use scarlett_runtime::workspace::local_sandbox::LocalFactorySandbox;
use serde_json::{Value, json};

use super::{controller_not_found, native_json, plain_loopback_request};
use crate::units::hono_decode_component;

const DEFAULT_FAILURE: &str = "error reading controller workspace status";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Init {
    Complete {
        has_workspace: bool,
        is_ready: bool,
    },
    Failed {
        message: Option<String>,
        status: Option<u16>,
    },
}

fn response(controller_id: &str, init: Init) -> (StatusCode, Value) {
    if controller_id != "code" {
        return (StatusCode::NOT_FOUND, controller_not_found(controller_id));
    }
    match init {
        Init::Complete {
            has_workspace,
            is_ready,
        } => (
            StatusCode::OK,
            json!({"hasWorkspace":has_workspace,"isReady":is_ready}),
        ),
        Init::Failed { message, status } => (
            status
                .and_then(|code| StatusCode::from_u16(code).ok())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            json!({"error":message.as_deref().unwrap_or(DEFAULT_FAILURE)}),
        ),
    }
}

pub(in crate::units) fn route_controller(path: &str) -> Option<&str> {
    match path.split('/').collect::<Vec<_>>().as_slice() {
        ["", "api", "agent-controller", controller, "workspace"] => {
            (!controller.is_empty()).then_some(*controller)
        }
        _ => None,
    }
}

pub(in crate::units) fn route_method(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD)
}

async fn workspace_root_is_ready(root: &Path) -> std::io::Result<bool> {
    let mut current = Path::new("/").to_path_buf();
    for component in root.components().skip(1) {
        current.push(component.as_os_str());
        match tokio::fs::metadata(&current).await {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return match tokio::fs::symlink_metadata(&current).await {
                    Ok(_) => Ok(false),
                    Err(error) if error.kind() == ErrorKind::NotFound => Ok(true),
                    Err(error) => Err(error),
                };
            }
            Err(error) if error.kind() == ErrorKind::NotADirectory => return Ok(false),
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

async fn factory_status(factory: Option<&LocalFactorySandbox>) -> Init {
    let Some(factory) = factory else {
        return Init::Complete {
            has_workspace: false,
            is_ready: false,
        };
    };
    let root = Path::new(factory.root());
    let mut parts = root.components();
    let configured = parts.next() == Some(Component::RootDir)
        && matches!(parts.next(), Some(Component::Normal(_)))
        && parts.all(|part| matches!(part, Component::Normal(_)))
        && !factory.root().contains('\0');
    let is_ready = if configured {
        match workspace_root_is_ready(root).await {
            Ok(is_ready) => is_ready,
            Err(error) => {
                tracing::warn!(kind = ?error.kind(), "controller workspace root inspection failed");
                return Init::Failed {
                    message: None,
                    status: None,
                };
            }
        }
    } else {
        false
    };
    Init::Complete {
        has_workspace: true,
        is_ready,
    }
}

pub(super) async fn try_handle(
    factory: Option<&LocalFactorySandbox>,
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
    let controller = hono_decode_component(controller);
    let (status, body) = if controller == "code" {
        response(&controller, factory_status(factory).await)
    } else {
        (StatusCode::NOT_FOUND, controller_not_found(&controller))
    };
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

    const ROUTE: &[u8] = include_bytes!(
        "../../../../rust/parity/factory-controller-workspace-glm-route-original.json"
    );
    const HTTP: &[u8] = include_bytes!(
        "../../../../rust/parity/factory-controller-workspace-glm-http-original.json"
    );

    fn factory(root: &Path) -> LocalFactorySandbox {
        use scarlett_runtime::workspace::local_sandbox::SandboxEnv;
        LocalFactorySandbox::new(
            root.to_str().expect("UTF-8 root"),
            SandboxEnv::Fixed(Default::default()),
        )
    }

    #[tokio::test]
    async fn factory_binding_matches_the_pinned_route_without_creating_a_root() {
        let row = rows(ROUTE)
            .into_iter()
            .find(|row| row["name"] == "factory_binding")
            .expect("captured case");
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path().join("uninitialized");
        let (status, body) = response("code", factory_status(Some(&factory(&root))).await);
        assert!(!root.exists());
        assert_eq!(
            u64::from(status.as_u16()),
            row["status"].as_u64().expect("status")
        );
        assert_eq!(body, row["body"]);

        let absent_ancestor = directory.path().join("not-created").join("workspace");
        let (status, body) = response(
            "code",
            factory_status(Some(&factory(&absent_ancestor))).await,
        );
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, row["body"]);
        assert!(!absent_ancestor.parent().expect("parent").exists());
    }

    #[test]
    fn failures_match_the_pinned_route() {
        let rows = rows(ROUTE);
        let complete = Init::Complete {
            has_workspace: true,
            is_ready: true,
        };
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
            ("missing_controller", "missing", complete.clone()),
            ("empty_controller_id", "", complete),
        ];
        for (name, id, init) in cases {
            let row = rows
                .iter()
                .find(|row| row["name"] == name)
                .expect("captured case");
            let (status, body) = response(id, init);
            assert_eq!(
                u64::from(status.as_u16()),
                row["status"].as_u64().expect("status"),
                "{name}"
            );
            assert_eq!(body, row["body"], "{name}");
        }
    }

    #[tokio::test]
    async fn absent_and_unavailable_bindings_match_captured_status_shapes() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let file = directory.path().join("not-a-workspace");
        std::fs::write(&file, b"leave intact").expect("obstruct factory root");
        let unavailable = factory(&file);
        let captures = rows(ROUTE);
        for (capture, binding) in [
            ("unconfigured", None),
            ("static_pending", Some(&unavailable)),
        ] {
            let row = captures
                .iter()
                .find(|row| row["name"] == capture)
                .expect("captured case");
            let (status, body) = response("code", factory_status(binding).await);
            assert_eq!(
                u64::from(status.as_u16()),
                row["status"].as_u64().expect("status"),
            );
            assert_eq!(body, row["body"]);
        }
        assert_eq!(
            std::fs::read(&file).expect("obstruction preserved"),
            b"leave intact",
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dangling_workspace_root_or_ancestor_is_not_reported_ready() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("temporary directory");
        let dangling_target = directory.path().join("not-created");
        let dangling_root = directory.path().join("root-link");
        symlink(&dangling_target, &dangling_root).expect("create dangling root symlink");

        let dangling_parent = directory.path().join("parent-link");
        symlink(&dangling_target, &dangling_parent).expect("create dangling ancestor symlink");
        let nested_root = dangling_parent.join("workspace");

        for root in [&dangling_root, &nested_root] {
            let (status, body) = response("code", factory_status(Some(&factory(root))).await);
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body, json!({"hasWorkspace":true,"isReady":false}));
        }
        assert!(!dangling_target.exists());
    }

    #[tokio::test]
    async fn mounted_workspace_binding_does_not_open_the_database() {
        use std::sync::Arc;

        use axum::{Extension, extract::State};
        use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;

        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path().join("factory-root");
        let mut storage = super::super::test_support::storage();
        storage.pool.close().await;
        storage.sessions = Arc::new(scarlett_runtime::session_runtime::SessionRegistry::new(
            factory(&root),
        ));
        let registry = Arc::new(super::super::test_support::registry());
        let live_runs = Arc::new(LiveRunRegistry::default());
        let read_workspace = || {
            super::super::handle(
                State(crate::units::original::Original::Disabled),
                Extension(storage.clone()),
                Extension(Arc::clone(&registry)),
                Extension(Arc::clone(&live_runs)),
                request(Method::GET, "/api/agent-controller/code/workspace"),
            )
        };
        for is_ready in [true, false] {
            if !is_ready {
                std::fs::write(&root, b"obstruction").expect("obstruct factory root");
            }
            let reply = read_workspace().await;
            assert_eq!(reply.status(), StatusCode::OK);
            let body = axum::body::to_bytes(reply.into_body(), 1024)
                .await
                .expect("body reads");
            assert_eq!(
                serde_json::from_slice::<Value>(&body).expect("body parses"),
                json!({"hasWorkspace":true,"isReady":is_ready})
            );
            if is_ready {
                assert!(!root.exists());
            }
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

    #[tokio::test]
    async fn live_requests_match_the_shipped_app() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let factory = factory(directory.path());
        for row in rows(HTTP) {
            let name = row["name"].as_str().expect("name");
            let method = Method::from_bytes(row["method"].as_str().expect("method").as_bytes())
                .expect("method");
            let Some(answer) = try_handle(
                Some(&factory),
                request(method.clone(), row["path"].as_str().expect("path")),
            )
            .await
            else {
                assert_ne!(
                    row["body"],
                    json!({"hasWorkspace":true,"isReady":true}),
                    "{name}"
                );
                continue;
            };
            assert_eq!(
                u64::from(answer.status().as_u16()),
                row["status"].as_u64().expect("status"),
                "{name}"
            );
            if method == Method::HEAD {
                assert_eq!(row["body"], Value::from(""), "{name}");
                continue;
            }
            let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX)
                .await
                .expect("body reads");
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).expect("body parses"),
                row["body"],
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn an_authorized_route_is_refused_off_loopback() {
        let mut far = request(Method::GET, "/api/agent-controller/code/workspace");
        far.headers_mut().insert(
            "host",
            axum::http::HeaderValue::from_static("example.invalid:4127"),
        );
        let answer = try_handle(None, far).await.expect("route answers");
        assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);
    }
}
