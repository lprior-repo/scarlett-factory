//! Native validation, local-session authorization and skill preparation for controller skill
//! requests. Invocation still answers through the original until the session send owner lands.

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State as AxumState, rejection::PathRejection};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::original::{self, Original};

use super::factory_workspace_skills::{
    Lookup, find_effective_skill, invocation_contents, invocation_message,
};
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

/// Which route answered: `prepare` only resolves the skill, `invoke` also dispatches it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    Prepare,
    Invoke,
}

pub(super) async fn prepare(
    AxumState(original): AxumState<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    handle(Route::Prepare, original, storage, path, request).await
}

pub(super) async fn invoke(
    AxumState(original): AxumState<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    handle(Route::Invoke, original, storage, path, request).await
}

async fn handle(
    route: Route,
    original: Original,
    storage: ProjectReads,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return original::proxy(AxumState(original), request).await;
    }
    let Ok(Path(controller_id)) = path else {
        return original::proxy(AxumState(original), request).await;
    };
    let (parts, body) = request.into_parts();
    let denied = |status, code: &str, message: &str| {
        native_json(
            status,
            json!({"error": code, "message": message}),
            &parts.headers,
        )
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
    let Some(skill_request) = parse_body(&input) else {
        return denied(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Invalid skill invocation request.",
        );
    };
    let session_id = skill_request.session_id;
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
    match session_access(&storage.pool, session_id).await {
        Ok(true) => match storage.sessions.get_session(session_id) {
            None => denied(
                StatusCode::NOT_FOUND,
                "session_not_found",
                "Agent controller session not found.",
            ),
            Some(session) => match route {
                Route::Invoke => {
                    proxy_or_unavailable(original, Request::from_parts(parts, Body::from(bytes)))
                        .await
                }
                Route::Prepare => {
                    let project =
                        factory_live_sessions::live_sessions::LiveSession::project_id(&*session);
                    let workspace =
                        factory_live_sessions::live_sessions::LiveSession::workspace_root(&*session);
                    match find_effective_skill(
                        &storage.pool,
                        project.as_deref(),
                        skill_request.name,
                        workspace.as_ref(),
                    )
                        .await
                    {
                        Ok(Lookup::Found(skill)) => {
                            let contents =
                                invocation_contents(&skill, skill_request.arguments);
                            let message = invocation_message(&skill.name, &contents);
                            native_json(
                                StatusCode::OK,
                                json!({"ok": true, "skill": skill.name, "message": message}),
                                &parts.headers,
                            )
                        }
                        Ok(Lookup::NotFound) => denied(
                            StatusCode::NOT_FOUND,
                            "skill_not_found",
                            &format!("Skill not found: {}.", skill_request.name),
                        ),
                        Ok(Lookup::Unsupported) => {
                            proxy_or_unavailable(
                                original,
                                Request::from_parts(parts, Body::from(bytes)),
                            )
                            .await
                        }
                        Err(error) => {
                            eprintln!("Native skill preparation failed: {error}");
                            denied(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "internal_error",
                                "Internal server error.",
                            )
                        }
                    }
                }
            },
        },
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

/// The validated fields of a skill request body.
#[derive(Debug, PartialEq, Eq)]
struct SkillRequest<'a> {
    session_id: &'a str,
    name: &'a str,
    arguments: Option<&'a str>,
}

fn parse_body(input: &Value) -> Option<SkillRequest<'_>> {
    let object = input.as_object()?;
    let session_id = object.get("sessionId")?.as_str()?;
    if session_id.is_empty() || session_id.encode_utf16().count() > MAX_SESSION_ID_LENGTH {
        return None;
    }
    let name = object.get("name")?.as_str()?;
    if name.len() > 64 || !is_skill_name(name) {
        return None;
    }
    let arguments = match object.get("arguments") {
        None => None,
        Some(arguments) => {
            let value = arguments.as_str()?;
            if value.encode_utf16().count() > MAX_ARGUMENTS_LENGTH {
                return None;
            }
            Some(value)
        }
    };
    Some(SkillRequest {
        session_id,
        name,
        arguments,
    })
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
    use super::{SkillRequest, is_auth_uuid, is_skill_name, parse_body};
    use serde_json::json;

    #[test]
    fn accepts_original_skill_name_and_session_shape() {
        assert_eq!(
            parse_body(
                &json!({"sessionId":"session","name":"prepare-release","arguments":"--dry-run"})
            ),
            Some(SkillRequest {
                session_id: "session",
                name: "prepare-release",
                arguments: Some("--dry-run"),
            })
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
