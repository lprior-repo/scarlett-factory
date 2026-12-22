use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};

use crate::units::add_cors;

pub(super) async fn handle(request: Request) -> Response {
    route_not_found(request.headers())
}

pub(super) async fn handle_write(headers: &HeaderMap) -> Response {
    route_not_found(headers)
}

fn route_not_found(headers: &HeaderMap) -> Response {
    let mut response = (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
        "404 Not Found",
    )
        .into_response();
    add_cors(headers, response.headers_mut());
    response
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{registry, storage};
    use super::super::{BODY_LIMIT, Original};
    use axum::{
        Extension,
        body::{Body, to_bytes},
        extract::State,
        http::{Method, Request, header},
    };
    use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;
    use serde_json::Value;
    use std::sync::Arc;

    
    const LIVE_ACTIVE: &str = "/api/agent-controller/code/sessions/active-run-glm-live/active";
    const LIVE_ACTIVE_SCOPE: &str =
        "/api/agent-controller/code/sessions/active-run-glm-live/active?sessionScope=retired";
    const COLD_ACTIVE: &str = "/api/agent-controller/code/sessions/active-run-glm-cold/active";
    const NEVER_ACTIVE: &str = "/api/agent-controller/code/sessions/active-run-glm-never/active";
    const UNKNOWN_ACTIVE: &str =
        "/api/agent-controller/unknown/sessions/active-run-glm-never/active";

    

    async fn replay(
        live_runs: &Arc<LiveRunRegistry>,
        method: Method,
        uri: &str,
        origin: Option<&str>,
        body: &'static str,
    ) -> (u64, Option<String>, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "127.0.0.1");
        if let Some(origin) = origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        let request = builder.body(Body::from(body)).expect("request builds");
        let response = super::super::handle(
            State(Original::Disabled),
            Extension(storage()),
            Extension(Arc::new(registry())),
            Extension(Arc::clone(live_runs)),
            request,
        )
        .await;
        let status = u64::from(response.status().as_u16());
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let bytes = to_bytes(response.into_body(), BODY_LIMIT)
            .await
            .expect("body reads");
        let value = serde_json::from_slice::<Value>(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        (status, content_type, value)
    }

    
}
