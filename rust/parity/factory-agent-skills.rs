//! Native validation and local-session authorization for controller skill requests.

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State as AxumState, rejection::PathRejection};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::original::Original;

use super::{ProjectReads, factory_webhooks::proxy_or_unavailable, native_json};

const CONTROLLER_ID: &str = "code";
const LOCAL_USER_ID: &str = "local";
const MAX_SESSION_ID_LENGTH: usize = 512;
const MAX_ARGUMENTS_LENGTH: usize = 16_384;
const MAX_BODY_LENGTH: usize = 64 * 1024 * 1024;
const SESSION_ACCESS: &str = "SELECT EXISTS (\
    SELECT 1 FROM source_control_sessions s \
    WHERE s.session_id = $1 AND s.org_id = $2 AND s.project_repository_id IS NOT NULL \
        AND (s.visibility IS DISTINCT FROM 'private' OR s.user_id = $3)\
)";

pub(super) async fn prepare(
    AxumState(original): AxumState<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    handle(original, storage.pool, path, request).await
}

pub(super) async fn invoke(
    AxumState(original): AxumState<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    handle(original, storage.pool, path, request).await
}

async fn handle(
    original: Original,
    pool: PgPool,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return super::factory_route_registry::fallback(AxumState(original), request).await;
    }
    let (parts, body) = request.into_parts();
    let denied = |status, code: &str, message: &str| {
        native_json(
            status,
            json!({"error": code, "message": message}),
            &parts.headers,
        )
    };
    let Ok(Path(controller_id)) = path else {
        return denied(
            StatusCode::NOT_FOUND,
            "controller_not_found",
            "Agent controller not found.",
        );
    };
    if !local_request(&parts.headers) {
        return denied(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Authentication required.",
        );
    }
    if controller_id != CONTROLLER_ID {
        return denied(
            StatusCode::NOT_FOUND,
            "controller_not_found",
            "Agent controller not found.",
        );
    }
    let Ok(bytes) = to_bytes(body, MAX_BODY_LENGTH).await else {
        return denied(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Invalid JSON body.",
        );
    };
    let Ok(input) = serde_json::from_slice::<Value>(&bytes) else {
        return denied(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Invalid JSON body.",
        );
    };
    let Some(session_id) = parse_body(&input) else {
        return denied(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Invalid skill invocation request.",
        );
    };
    if session_id == LOCAL_USER_ID {
        return denied(
            StatusCode::NOT_FOUND,
            "session_not_found",
            "Agent controller session not found.",
        );
    }
    if !is_auth_uuid(session_id) {
        return denied(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Invalid skill invocation request.",
        );
    }
    match session_access(&pool, session_id).await {
        Ok(true) => {
            proxy_or_unavailable(original, Request::from_parts(parts, Body::from(bytes))).await
        }
        Ok(false) => denied(
            StatusCode::FORBIDDEN,
            "session_forbidden",
            "Session access denied.",
        ),
        Err(error) => {
            eprintln!("Native skill session authorization failed: {error}");
            denied(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "Internal server error.",
            )
        }
    }
}

fn parse_body(input: &Value) -> Option<&str> {
    let object = input.as_object()?;
    let session_id = object.get("sessionId")?.as_str()?;
    if session_id.is_empty() || session_id.encode_utf16().count() > MAX_SESSION_ID_LENGTH {
        return None;
    }
    let name = object.get("name")?.as_str()?;
    if name.len() > 64 || !is_skill_name(name) {
        return None;
    }
    if let Some(arguments) = object.get("arguments")
        && arguments
            .as_str()
            .is_none_or(|value| value.encode_utf16().count() > MAX_ARGUMENTS_LENGTH)
    {
        return None;
    }
    Some(session_id)
}

fn is_skill_name(name: &str) -> bool {
    let mut previous_hyphen = true;
    name.bytes().all(|byte| {
        if byte.is_ascii_lowercase() || byte.is_ascii_digit() {
            previous_hyphen = false;
            true
        } else if byte == b'-' && !previous_hyphen {
            previous_hyphen = true;
            true
        } else {
            false
        }
    }) && !previous_hyphen
}

fn is_auth_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            14 => matches!(byte.to_ascii_lowercase(), b'1'..=b'8'),
            19 => matches!(byte.to_ascii_lowercase(), b'8' | b'9' | b'a' | b'b'),
            _ => byte.is_ascii_hexdigit(),
        })
}

fn local_request(headers: &HeaderMap) -> bool {
    let mut hosts = headers.get_all(header::HOST).iter();
    let Some(host) = hosts
        .next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<axum::http::uri::Authority>().ok())
    else {
        return false;
    };
    if hosts.next().is_some()
        || !(host.host() == "127.0.0.1" || host.host().eq_ignore_ascii_case("localhost"))
    {
        return false;
    }
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let Some(origin) = origins.next() else {
        return true;
    };
    origins.next().is_none()
        && origin
            .to_str()
            .ok()
            .and_then(|value| reqwest::Url::parse(value).ok())
            .is_some_and(|url| matches!(url.host_str(), Some("localhost" | "127.0.0.1")))
}

async fn session_access(pool: &PgPool, session_id: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(SESSION_ACCESS)
        .bind(session_id)
        .bind(LOCAL_USER_ID)
        .bind(LOCAL_USER_ID)
        .fetch_one(pool)
        .await
}

#[cfg(test)]
mod tests {
    use super::{is_auth_uuid, is_skill_name, parse_body};
    use serde_json::json;

    #[test]
    fn accepts_original_skill_name_and_session_shape() {
        assert_eq!(
            parse_body(
                &json!({"sessionId":"session","name":"prepare-release","arguments":"--dry-run"})
            ),
            Some("session")
        );
    }

    #[test]
    fn rejects_invalid_skill_shape_and_names() {
        [
            json!(null),
            json!([]),
            json!({"sessionId":"","name":"skill"}),
            json!({"sessionId":"session","name":"Bad Name"}),
            json!({"sessionId":"session","name":"bad--name"}),
            json!({"sessionId":"session","name":"skill","arguments":null}),
        ]
        .iter()
        .for_each(|input| assert_eq!(parse_body(input), None));
        assert!(!is_skill_name("-skill"));
        assert!(!is_skill_name("skill-"));
    }

    #[test]
    fn auth_uuid_requires_rfc_variant_and_version() {
        assert!(is_auth_uuid("00000000-0000-4000-8000-000000000001"));
        assert!(!is_auth_uuid("00000000-0000-0000-0000-000000000001"));
        assert!(!is_auth_uuid("00000000-0000-4000-7000-000000000001"));
    }
}
