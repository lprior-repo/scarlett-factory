use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, State as AxumState, rejection::PathRejection};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use std::sync::Arc;

use crate::original::Original;

use super::request_auth::{LOCAL_USER_ID, RequestAuth, resolve_request_auth};
use super::agent_controller::{Registry, TurnRuntime, submit_message};
use super::{ProjectReads, native_json};
use scarlett_runtime::session_runtime::workspace_scope::WorkspaceScope;

const CONTROLLER_ID: &str = "code";
const MAX_SESSION_ID_LENGTH: usize = 512;
const MAX_ARGUMENTS_LENGTH: usize = 16_384;
const MAX_BODY_LENGTH: usize = 64 * 1024 * 1024;
const SESSION_SCOPE: &str = "SELECT s.factory_project_id, NULLIF(s.origin_session_id,'') IS NOT NULL, r.id::text
    FROM source_control_sessions s
    JOIN factory_project_repositories r ON r.id::text = s.project_repository_id
    JOIN factory_project_source_control_connections c ON c.id::text = r.connection_id AND c.factory_project_id = s.factory_project_id
    JOIN projects p ON p.id::text = s.factory_project_id AND p.org_id = s.org_id
    WHERE s.session_id = $1 AND s.org_id = $2 AND c.integration_id = ANY($4)
        AND (s.visibility IS DISTINCT FROM 'private' OR s.user_id = $3)";

pub(super) enum Activation {
    Absent,
    Hidden,
    Ready(String),
}

pub(super) async fn prepare(
    AxumState(original): AxumState<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<Registry>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    handle(original, &storage, &registry, None, path, request).await
}

pub(super) async fn invoke(
    AxumState(original): AxumState<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<Registry>>,
    Extension(runtime): Extension<Arc<TurnRuntime>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    handle(original, &storage, &registry, Some(&runtime), path, request).await
}

async fn handle(
    original: Original,
    storage: &ProjectReads,
    registry: &Registry,
    runtime: Option<&TurnRuntime>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return super::route_registry_api::fallback(AxumState(original), request).await;
    }
    let auth = resolve_request_auth(&request);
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
    let Ok(auth) = auth else {
        return denied(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Authentication required.",
        );
    };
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
    if session_id != LOCAL_USER_ID && !is_auth_uuid(session_id) {
        return denied(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Invalid skill invocation request.",
        );
    }
    let internal = || {
        denied(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Internal server error.",
        )
    };
    let scope = if session_id == LOCAL_USER_ID {
        None
    } else {
        match sqlx::query_as::<_, (String, bool, String)>(SESSION_SCOPE)
            .bind(session_id)
            .bind(&auth.org_id)
            .bind(&auth.user_id)
            .bind(storage.integrations)
            .fetch_optional(&storage.pool)
            .await
        {
            Ok(Some((project_id, side, repository))) => {
                let Ok(project_uuid) = uuid::Uuid::parse_str(&project_id) else {
                    tracing::error!("skill session project id is not a uuid");
                    return internal();
                };
                Some((
                    super::contract::ProjectScope::new(auth.org_id.clone(), project_uuid),
                    side,
                    repository,
                ))
            }
            Ok(None) => {
                return denied(
                    StatusCode::FORBIDDEN,
                    "session_forbidden",
                    "Session access denied.",
                );
            }
            Err(error) => {
                tracing::error!(%error, "skill session lookup failed");
                return internal();
            }
        }
    };
    let thread = match registry.active_thread(
        storage,
        session_id,
        scope.as_ref().map(|(scope, _, _)| scope),
    )
        .await
    {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            return denied(
                StatusCode::NOT_FOUND,
                "session_not_found",
                "Agent controller session not found.",
            );
        }
        Err(error) => {
            tracing::error!(%error, "skill thread lookup failed");
            return internal();
        }
    };
    let name = input["name"].as_str().unwrap_or_default();
    let missing = || {
        denied(
            StatusCode::NOT_FOUND,
            "skill_not_found",
            &format!("Skill not found: {name}."),
        )
    };
    if super::factory_boards::REVIEW_ONLY_SKILLS.contains(&name) {
        let Some((scope, side, _)) = &scope else {
            return missing();
        };
        let project = scope.project_id().to_string();
        let allowed = sqlx::query_scalar::<_, bool>(
            "SELECT (count(*)=0 AND $5) OR
                (count(*) FILTER (WHERE status='active')=1 AND
                 count(*) FILTER (WHERE status='active' AND role='review' AND thread_id=$4)=1)
             FROM factory_run_bindings WHERE org_id=$1 AND factory_project_id=$2 AND session_id=$3",
        )
        .bind(&auth.org_id)
        .bind(&project)
        .bind(session_id)
        .bind(&thread)
        .bind(side)
        .fetch_one(&storage.pool)
        .await;
        if !matches!(allowed, Ok(true)) {
            return missing();
        }
    }
    let mut contents = match activation(
        storage,
        &auth,
        session_id,
        scope
            .as_ref()
            .map(|(scope, _, _)| scope.project_id().to_string())
            .as_deref(),
        name,
        &parts.headers,
    )
    .await
    {
        Ok(Activation::Ready(text)) => text,
        Ok(_) => return missing(),
        Err(response) => return response,
    };
    if let Some(args) = input["arguments"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        contents.push_str("\n\nARGUMENTS: ");
        contents.push_str(args);
    }
    let message = format!(
        "<skill name=\"{name}\">\n{}\n</skill>",
        contents.trim().replace("</skill>", "&lt;/skill&gt;")
    );
    if let Some(runtime) = runtime {
        use scarlett_runtime::run_start::checkout::{BUILD_SKILL, check_build_repository};
        if name == BUILD_SKILL {
            if let Some((scope, false, repository)) = &scope {
                let project = scope.project_id().to_string();
                return match check_build_repository(&auth.org_id, &project, Some(repository)).await {
                    Err(reason) => {
                        denied(StatusCode::CONFLICT, "repository_setup_required", &reason)
                    }
                    Ok(()) => denied(
                        StatusCode::CONFLICT,
                        "work_item_run_required",
                        "Start factory-build from the work item so the run can use the mapped repository.",
                    ),
                };
            }
            return denied(
                StatusCode::CONFLICT,
                "repository_setup_required",
                "Cannot start factory-build without a trusted Factory project repository.",
            );
        }
        let project = scope.as_ref().map(|(scope, _, _)| scope.project_id().to_string());
        let identity = super::agent_controller::lifecycle::TurnIdentity {
            org: &auth.org_id,
            principal: &auth.user_id,
            project: project.as_deref().unwrap_or("local"),
            ..super::agent_controller::lifecycle::TurnIdentity::local()
        };
        let result = submit_message(
            runtime,
            registry,
            storage,
            session_id.to_owned(),
            Some(&thread),
            &message,
            &parts.headers,
            identity,
        )
        .await;
        if !result.status().is_success() {
            return result;
        }
    }
    native_json(
        StatusCode::OK,
        json!({"ok":true,"skill":name,"message":message}),
        &parts.headers,
    )
}

async fn activation(
    storage: &ProjectReads,
    auth: &RequestAuth,
    session: &str,
    project: Option<&str>,
    name: &str,
    headers: &HeaderMap,
) -> Result<Activation, Response> {
    #[cfg(target_os = "linux")]
    let scoped = project
        .and_then(|project| uuid::Uuid::parse_str(project).ok())
        .map(|project| WorkspaceScope::new(&auth.org_id, project, &auth.user_id))
        .and_then(|scope| {
            storage
                .sessions
                .session_workspace_scoped(session, &scope)
                .map(|entry| (scope, entry))
        });
    #[cfg(target_os = "linux")]
    if let Some((scope, entry)) = scoped {
        use super::workspaces::{registrations, workspace_skills};
        let identifier = name.to_owned();
        let result = registrations::read_entry(storage, &scope, entry, move |checkout| {
            workspace_skills::activation(checkout, &identifier)
        })
        .await
        .map_err(|error| registrations::unavailable(headers, error))?;
        match result {
            Some(Ok(Activation::Absent)) => {}
            Some(Ok(skill)) => return Ok(skill),
            None => return Ok(Activation::Hidden),
            Some(Err(_)) => {
                return Err(native_json(
                    StatusCode::SERVICE_UNAVAILABLE,
                    json!({"error":"Workspace skills unavailable"}),
                    headers,
                ));
            }
        }
    }
    let Some(project) = project else {
        return Ok(Activation::Absent);
    };
    let Some(mut skill) =
        super::decision_kickoff::project_skill(&storage.pool, &auth.org_id, project, name)
            .await
            .map_err(|error| {
                tracing::error!(?error, "project skill lookup failed");
                native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"internal_error","message":"Internal server error."}),
                    headers,
                )
            })?
    else {
        return Ok(Activation::Absent);
    };
    if skill.pointer("/frontmatter/user-invocable") == Some(&Value::Bool(false)) {
        return Ok(Activation::Hidden);
    }
    Ok(match skill["content"].take() {
        Value::String(content) if !content.trim().is_empty() => Activation::Ready(content),
        _ => Activation::Hidden,
    })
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

pub(super) fn is_skill_name(name: &str) -> bool {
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
