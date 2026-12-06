//! Native not-found contract for the disabled Mastra knowledge route family.
//!
//! Scarlett's `src/mastra/index.ts:131-171` does not configure `knowledge`, and
//! `@mastra/server/dist/routes-BZIBhu2P.js:1293-1333` excludes its opt-in routes
//! unless that option is enabled. The shipped app therefore answers these paths
//! as ordinary unmatched routes; no knowledge provider branch is reachable.
use axum::{
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    response::Response,
};

use super::{Original, original};

pub(super) async fn handle(State(original): State<Original>, request: Request) -> Response {
    if request.method() != Method::GET {
        return original::proxy(State(original), request).await;
    }
    let path = request.uri().path();
    if !knowledge_path(path) {
        return original::proxy(State(original), request).await;
    }
    let mut response = Response::new("404 Not Found".into());
    *response.status_mut() = StatusCode::NOT_FOUND;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    super::factory_health::add_cors(request.headers(), response.headers_mut());
    response
}
fn knowledge_path(path: &str) -> bool {
    path == "/api/knowledge"
        || path
            .strip_prefix("/api/knowledge/")
            .is_some_and(|rest| !rest.is_empty())
}
