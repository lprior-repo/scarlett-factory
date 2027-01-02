use axum::Extension;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;

use super::super::{Original, ProjectReads, request_gate};
use super::result::{StatusResponse, fetch_failure};
use super::{
    DirectGitLab, check_linked_host, error, local_project_id, mr_result, owns_project,
    path_segment, respond, store_failure, tenant_refusal,
};

const LOCAL: &str = "local";
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const LINKED_TARGET_SQL: &str = "SELECT c.id::text AS connection_id, r.external_id, r.slug, \
    CASE WHEN jsonb_typeof(connection_i.provider_metadata::jsonb->'host') = 'string' \
      THEN connection_i.provider_metadata->>'host' END AS connection_host, \
    CASE WHEN jsonb_typeof(target_i.provider_metadata::jsonb->'host') = 'string' \
      THEN target_i.provider_metadata->>'host' END AS target_host, \
    target_i.provider_metadata->'connection'->>'type' AS connection_type, \
    COALESCE(jsonb_typeof(target_i.provider_metadata::jsonb->'connection'->'accessToken') = 'string' \
      AND target_i.provider_metadata->'connection'->>'accessToken' <> '', FALSE) AS oauth_valid, \
    CASE WHEN jsonb_typeof(target_i.provider_metadata::jsonb->'connection'->'installationId') = 'number' \
      THEN target_i.provider_metadata->'connection'->>'installationId' END AS platform_installation_id \
    FROM factory_project_source_control_connections c \
    JOIN projects p ON p.id::text = c.factory_project_id AND p.org_id = $1 \
    JOIN factory_project_repositories pr ON pr.connection_id = c.id::text AND pr.id::text = $3 \
    JOIN source_control_repositories r ON r.id::text = pr.repository_id \
    JOIN source_control_installations target_i ON target_i.id::text = r.installation_id \
      AND target_i.org_id = $1 AND target_i.integration_id = 'gitlab' AND target_i.id::text = c.installation_id \
    JOIN source_control_installations connection_i ON connection_i.id::text = c.installation_id \
      AND connection_i.org_id = $1 AND connection_i.integration_id = 'gitlab' \
    WHERE p.id = $2::uuid AND c.integration_id = 'gitlab'";

#[derive(sqlx::FromRow)]
pub(super) struct LinkedTarget {
    pub(super) connection_id: String,
    pub(super) external_id: String,
    pub(super) slug: String,
    connection_host: Option<String>,
    target_host: Option<String>,
    connection_type: Option<String>,
    oauth_valid: bool,
    platform_installation_id: Option<String>,
}

pub(in crate::units) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if !matches!(*request.method(), axum::http::Method::GET | axum::http::Method::HEAD) {
        return crate::units::route_registry_api::fallback(State(original), request).await;
    };
    if let Some(refusal) = tenant_refusal(&request) {
        return respond(refusal, request.headers());
    }
    let Some(factory_project_id) = local_project_id(&request) else {
        return respond(
            error(StatusCode::BAD_REQUEST, "invalid_request"),
            request.headers(),
        );
    };
    let segments: Vec<&str> = request.uri().path().split('/').collect();
    let (project_repository_id, raw_number) = match segments.as_slice() {
        ["", "web", "gitlab", "projects", id, "prs", number] => {
            (path_segment(id), path_segment(number))
        }
        _ => return request_gate::not_found(&request),
    };
    let Some(number) = safe_positive_integer(&raw_number) else {
        return respond(
            error(StatusCode::BAD_REQUEST, "invalid_request"),
            request.headers(),
        );
    };
    let Ok(project) = uuid::Uuid::parse_str(&factory_project_id) else {
        return respond(error(StatusCode::BAD_REQUEST, "invalid_factory_project_id"), request.headers());
    };
    if !super::project_allowed(&request, project) {
        return respond(error(StatusCode::FORBIDDEN, "gitlab_project_scope_mismatch"), request.headers());
    }
    match owns_project(&storage.pool, factory_project_id.as_ref()).await {
        Ok(true) => {}
        Ok(false) => {
            return respond(
                error(StatusCode::NOT_FOUND, "factory_project_not_found"),
                request.headers(),
            );
        }
        Err(store_error) => {
            return respond(
                store_failure("GitLab merge request project lookup", &store_error),
                request.headers(),
            );
        }
    }
    let target = match linked_target(
        &storage.pool,
        factory_project_id.as_ref(),
        &project_repository_id,
    )
    .await
    {
        Ok(Some(target)) => target,
        Ok(None) => {
            return respond(
                error(StatusCode::NOT_FOUND, "project_repository_not_found"),
                request.headers(),
            );
        }
        Err(store_error) => {
            return respond(
                store_failure("GitLab merge request route store lookup", &store_error),
                request.headers(),
            );
        }
    };
    let Some(connection_host) = target.connection_host.as_deref() else {
        return respond(
            error(StatusCode::NOT_FOUND, "project_repository_not_found"),
            request.headers(),
        );
    };
    if connection_host.is_empty() {
        return respond(
            error(StatusCode::NOT_FOUND, "project_repository_not_found"),
            request.headers(),
        );
    }
    if !supported_connection(&target) {
        return respond(
            fetch_failure("GitLab installation connection metadata is invalid."),
            request.headers(),
        );
    }
    let gitlab = match storage.gitlab_for(LOCAL, &factory_project_id, &target.connection_id).await {
        Ok(Some(client)) => client,
        Ok(None) => return respond(error(StatusCode::SERVICE_UNAVAILABLE, "gitlab_not_configured"), request.headers()),
        Err(cause) => return respond(store_failure("GitLab credential lookup", &cause), request.headers()),
    };
    if let Err(message) = target.check_hosts(&gitlab) {
        return respond(fetch_failure(message), request.headers());
    }
    let project_id = format!("{}:{}", target.external_id, target.slug);
    project_merge_request(&gitlab, &project_id, number, request.headers()).await
}

pub(super) async fn linked_target(
    pool: &sqlx::PgPool,
    factory_project_id: &str,
    project_repository_id: &str,
) -> Result<Option<LinkedTarget>, sqlx::Error> {
    sqlx::query_as::<_, LinkedTarget>(LINKED_TARGET_SQL)
        .bind(LOCAL)
        .bind(factory_project_id)
        .bind(project_repository_id)
        .fetch_optional(pool)
        .await
}

async fn project_merge_request(
    gitlab: &DirectGitLab,
    project_id: &str,
    number: u64,
    headers: &axum::http::HeaderMap,
) -> Response {
    let number_text = number.to_string();
    let segments = ["merge_requests", number_text.as_str()];
    let mapped = match gitlab.read_project(project_id, &segments, &[]).await {
        Ok(Some(upstream)) => match mr_result::project_merge_request(number, &upstream) {
            Ok(body) => StatusResponse {
                status: StatusCode::OK,
                body,
            },
            Err(message) => fetch_failure(message),
        },
        Ok(None) => error(StatusCode::NOT_FOUND, "merge_request_not_found"),
        Err(mapped) => mapped,
    };
    respond(mapped, headers)
}

pub(super) fn safe_positive_integer(value: &str) -> Option<u64> {
    let (first, remaining) = value.split_at_checked(1)?;
    if first != "0"
        && first.bytes().all(|byte| byte.is_ascii_digit())
        && remaining.bytes().all(|byte| byte.is_ascii_digit())
    {
        let number = value.parse::<u64>().ok()?;
        return (number <= MAX_SAFE_INTEGER).then_some(number);
    }
    None
}

impl LinkedTarget {
    pub(super) fn check_hosts(&self, gitlab: &DirectGitLab) -> Result<(), String> {
        let connection = self.connection_host.as_deref().filter(|entry| !entry.is_empty());
        let target = self.target_host.as_deref().filter(|entry| !entry.is_empty());
        if connection.is_none() || target.is_none() {
            return Err("GitLab repository has no linked instance".to_owned());
        }
        check_linked_host(connection, gitlab.endpoint_host())?;
        check_linked_host(target, gitlab.endpoint_host())
    }
}

pub(super) fn supported_connection(target: &LinkedTarget) -> bool {
    match target.connection_type.as_deref() {
        Some("oauth") => target.oauth_valid,
        Some("app-installation") => target
            .platform_installation_id
            .as_deref()
            .and_then(|id| id.parse::<f64>().ok())
            .is_some_and(|id| id > 0.0 && id.fract() == 0.0 && id <= MAX_SAFE_INTEGER as f64),
        _ => false,
    }
}
