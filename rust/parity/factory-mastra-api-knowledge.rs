//! Native not-found contract for the disabled Mastra knowledge route family.
//!
//! Scarlett's `src/mastra/index.ts:131-171` does not configure `knowledge`, and
//! `@mastra/server/dist/routes-BZIBhu2P.js:1293-1333` excludes its opt-in routes
//! unless that option is enabled. The shipped app therefore answers these paths
//! as ordinary unmatched routes; no knowledge provider branch is reachable.
//! Hono's unmatched-path fallback is the plain-text default 404
//! (`hono/dist/hono-base.js:13-15,261-270`); Factory middleware is outermost
//! (`@mastra/factory/dist/factory.js:1654-1660`).
use axum::{
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};

use super::Original;

pub(super) async fn handle(State(_original): State<Original>, _request: Request) -> Response {
    // The shipped server excludes opt-in knowledge routes when knowledge is disabled; all paths/methods miss.
    not_found()
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "404 Not Found").into_response()
}
