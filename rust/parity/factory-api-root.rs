//! Deployer `rootHandler` for `GET /api` (`@mastra/deployer/dist/server/index.js:4326-4440`).
//! Registered only when the deployer is in dev mode or Swagger UI is enabled. The page is the
//! static template with one interpolation: `new URL(c.req.url).origin`, which is the request's
//! Host header under the `http` scheme with a lowercased host and the default port dropped.
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

const TEMPLATE: &str = include_str!("factory-api-root-template.html");

pub(super) async fn handle(method: Method, headers: HeaderMap) -> Response {
    if !matches!(method, Method::GET | Method::HEAD) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let Some(origin) = request_origin(&headers) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let html = TEMPLATE.replace("${baseUrl}", &origin);
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=UTF-8")],
        html,
    )
        .into_response()
}

fn request_origin(headers: &HeaderMap) -> Option<String> {
    let mut hosts = headers.get_all(header::HOST).iter();
    let host = hosts
        .next()?
        .to_str()
        .ok()?
        .parse::<axum::http::uri::Authority>()
        .ok()?;
    if hosts.next().is_some() {
        return None;
    }
    let host_name = host.host().to_ascii_lowercase();
    match host.port_u16() {
        None | Some(80) => Some(format!("http://{host_name}")),
        Some(port) => Some(format!("http://{host_name}:{port}")),
    }
}
