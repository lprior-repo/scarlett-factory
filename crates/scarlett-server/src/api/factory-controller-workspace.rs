use std::collections::HashMap;

use axum::{
    extract::Request,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{controller_not_found, native_json, plain_loopback_request};
use crate::units::hono_decode_component;

const DEFAULT_FAILURE: &str = "error reading controller workspace status";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::units) enum Init {
    Complete,
    Failed {
        message: Option<String>,
        status: Option<u16>,
    },
}

pub(in crate::units) type Controllers = HashMap<String, ()>;

pub(in crate::units) fn response(
    controllers: &Controllers,
    controller_id: &str,
    init: &Init,
) -> (StatusCode, Value) {
    if !controllers.contains_key(controller_id) {
        return (StatusCode::NOT_FOUND, controller_not_found(controller_id));
    }
    match init {
        Init::Complete => (StatusCode::OK, json!({"hasWorkspace":true,"isReady":true})),
        Init::Failed { message, status } => (
            status
                .and_then(|code| StatusCode::from_u16(code).ok())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            json!({"error":message.clone().unwrap_or_else(|| DEFAULT_FAILURE.to_owned())}),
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

pub(in crate::units) fn try_handle(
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

    const ROUTE: &[u8] = include_bytes!(
        "../../../../rust/parity/factory-controller-workspace-glm-route-original.json"
    );
    const HTTP: &[u8] = include_bytes!(
        "../../../../rust/parity/factory-controller-workspace-glm-http-original.json"
    );

    fn controllers() -> Controllers {
        HashMap::from([("code".to_owned(), ())])
    }

    #[test]
    fn factory_binding_matches_the_pinned_route() {
        let row = rows(ROUTE)
            .into_iter()
            .find(|row| row["name"] == "factory_binding")
            .expect("captured case");
        let (status, body) = response(&controllers(), "code", &Init::Complete);
        assert_eq!(
            u64::from(status.as_u16()),
            row["status"].as_u64().expect("status")
        );
        assert_eq!(body, row["body"]);
    }

    #[test]
    fn failures_match_the_pinned_route() {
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
            let (status, body) = response(&controllers(), id, &init);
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

    #[tokio::test]
    async fn live_requests_match_the_shipped_app() {
        for row in rows(HTTP) {
            let name = row["name"].as_str().expect("name");
            let method = Method::from_bytes(row["method"].as_str().expect("method").as_bytes())
                .expect("method");
            let Some(answer) = try_handle(
                &controllers(),
                &Init::Complete,
                request(method.clone(), row["path"].as_str().expect("path")),
            ) else {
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
        let answer = try_handle(&controllers(), &Init::Complete, far).expect("route answers");
        assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);
    }
}
