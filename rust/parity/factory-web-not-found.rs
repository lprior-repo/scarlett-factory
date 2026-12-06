//! Negative routing for the pinned, local Scarlett Factory HTTP surface.
//!
//! Only requests known to bypass the original SPA are handled. A known route
//! (even one not ported yet) is never treated as an unregistered route.

use std::borrow::Cow;

use axum::Extension;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::{Original, ProjectReads, add_cors, original, plain_loopback_request};

// Concrete GET registrations from the pinned Scarlett development bundle's
// Hono router. The wildcard is the SPA, not a handler for JSON requests here.
// Paths are relative to /web; parameters occupy one nonempty segment.
const LOCAL_GET_ROUTES: &[&str] = &[
    "/artifacts/list",
    "/channel-accounts",
    "/codebase/resolve",
    "/config/custom-providers",
    "/config/default-model",
    "/config/features",
    "/config/models",
    "/config/om",
    "/config/providers",
    "/config/providers/mastra/credits",
    "/config/versions",
    "/factory/projects",
    "/factory/projects/:id",
    "/factory/projects/:id/attention",
    "/factory/projects/:id/audit",
    "/factory/projects/:id/boards",
    "/factory/projects/:id/boards/:boardKey",
    "/factory/projects/:id/boards/:boardKey/phases",
    "/factory/projects/:id/decisions",
    "/factory/projects/:id/environment",
    "/factory/projects/:id/environment/builds",
    "/factory/projects/:id/environment/builds/:buildId",
    "/factory/projects/:id/feed-events",
    "/factory/projects/:id/health/thresholds",
    "/factory/projects/:id/intake-order",
    "/factory/projects/:id/intake-routes",
    "/factory/projects/:id/intake-routes/:routeId",
    "/factory/projects/:id/intake-routes/reroute",
    "/factory/projects/:id/intake/not-routed",
    "/factory/projects/:id/intake/skipped",
    "/factory/projects/:id/metrics",
    "/factory/projects/:id/run-queue",
    "/factory/projects/:id/sandbox-envs",
    "/factory/projects/:id/session-activity",
    "/factory/projects/:id/session-rows",
    "/factory/projects/:id/sessions",
    "/factory/projects/:id/source-control-connections",
    "/factory/projects/:id/work-items",
    "/factory/projects/:id/work-items/:workItemId/session-repository",
    "/factory/projects/:id/work-items/activity",
    "/factory/projects/:id/work-items/filter-options",
    "/factory/projects/:id/work-items/starters",
    "/factory/skills",
    "/fs/list",
    "/github/projects/:id/sessions",
    "/github/status",
    "/integrations/platform/connect-tools",
    "/integrations/platform/connect-tools/tools",
    "/jira/status",
    "/linear/status",
    "/source-control/projects/:id/sessions",
    "/source-control/projects/:id/settings",
    "/status",
    "/user-sessions/:sessionId",
    "/voice/settings",
    "/workspace/changes",
    "/workspace/changes/patches",
    "/workspace/file",
    "/workspace/files",
    "/workspace/rendered/list",
    "/workspace/tree",
];

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if storage.native_features
        && storage.integrations.is_empty()
        && request.method() == Method::GET
        && plain_loopback_request(&request)
        && explicitly_accepts_json(request.headers())
        && is_unregistered_web_get(request.uri().path())
    {
        let mut response = (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
            "404 Not Found",
        )
            .into_response();
        add_cors(request.headers(), response.headers_mut());
        return response;
    }
    original::proxy(State(original), request).await
}

fn is_unregistered_web_get(raw: &str) -> bool {
    let Some(tail) = raw
        .strip_prefix("/web")
        .filter(|s| s.is_empty() || s.starts_with('/'))
    else {
        return false;
    };
    let Some(path) = decode_path(tail) else {
        return false;
    };
    // The URL adapter may resolve dot segments before matching, and the fixture
    // router's optional integrations can register more routes in these trees.
    if path.split('/').any(|s| matches!(s, "." | ".."))
        || ["/github", "/gitlab", "/source-control"]
            .iter()
            .any(|prefix| {
                path.strip_prefix(prefix)
                    .is_some_and(|s| s.is_empty() || s.starts_with('/'))
            })
    {
        return false;
    }
    !LOCAL_GET_ROUTES
        .iter()
        .any(|pattern| matches_path(pattern, &path))
}

fn matches_path(pattern: &str, path: &str) -> bool {
    let mut actual = path.split('/');
    pattern.split('/').all(|segment| {
        actual
            .next()
            .is_some_and(|part| segment == part || (segment.starts_with(':') && !part.is_empty()))
    }) && actual.next().is_none()
}

fn decode_path(raw: &str) -> Option<Cow<'_, str>> {
    if raw.contains('\\') {
        return None;
    }
    if !raw.contains('%') {
        return Some(Cow::Borrowed(raw));
    }
    let mut bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    while let [byte, rest @ ..] = bytes {
        if *byte != b'%' {
            decoded.push(*byte);
            bytes = rest;
            continue;
        }
        let [high, low, remainder @ ..] = rest else {
            return None;
        };
        let value = (*high as char).to_digit(16)? as u8 * 16 + (*low as char).to_digit(16)? as u8;
        match value {
            // Hono preserves escapes for URI separators and percent itself.
            b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b'#' | b'%' => {
                decoded.extend_from_slice(&bytes[..3]);
            }
            0..=31 | b'\\' => return None,
            _ => decoded.push(value),
        }
        bytes = remainder;
    }
    String::from_utf8(decoded).ok().map(Cow::Owned)
}

fn explicitly_accepts_json(headers: &HeaderMap) -> bool {
    let mut accepts = headers.get_all(header::ACCEPT).iter();
    let Some(value) = accepts.next().and_then(|value| value.to_str().ok()) else {
        return false;
    };
    if accepts.next().is_some() {
        return false;
    }
    unquoted_parts(value, b',').any(|range| {
        let mut fields = unquoted_parts(range, b';');
        fields
            .next()
            .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
            && fields
                .find_map(|field| {
                    let field = field.trim();
                    field
                        .get(..2)
                        .filter(|prefix| prefix.eq_ignore_ascii_case("q="))
                        .map(|_| &field[2..])
                })
                .is_none_or(|q| {
                    q.trim_start()
                        .parse::<f64>()
                        .is_ok_and(|quality| quality > 0.0)
                })
    })
}

fn unquoted_parts(value: &str, delimiter: u8) -> impl Iterator<Item = &str> {
    let mut remaining = Some(value);
    std::iter::from_fn(move || {
        let part = remaining.take()?;
        let mut quoted = false;
        if let Some(end) = part.bytes().position(|byte| {
            if byte == b'"' {
                quoted = !quoted;
            }
            !quoted && byte == delimiter
        }) {
            remaining = part.get(end + 1..);
            Some(&part[..end])
        } else {
            Some(part)
        }
    })
}
