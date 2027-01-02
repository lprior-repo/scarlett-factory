use std::sync::Arc;

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::feed_events::Feed;
use super::intake_registry::RegistryError;
use super::factory_js_text::is_whitespace;
use super::manual_run_start::{
    self, Accepted, LiveController, SourceSession, StartRequest, Started,
};
use super::projects::is_uuid;
use super::run_review_scope::{is_own_publication, is_pull_request_review};
use super::session_repository::{RunRejection, RunTarget, run_target};
use super::work_item_patch_input::parse_create;
use super::contract::{ApiPrincipal, ProjectScope, agent_api::stored_scope::StoredScope};
use super::request_auth::resolve_request_auth;
use super::{ProjectReads, native_json};

const BODY_LIMIT: usize = 4_718_592;

const SOURCE_CHECK: &str = "
    WITH session AS (
        SELECT s.org_id, s.user_id, c.factory_project_id, s.factory_project_id::text AS session_project,
            c.integration_id, r.id::text AS link, s.branch, s.base_branch,
            EXISTS (SELECT 1 FROM source_control_installations i
                WHERE i.id::text = c.installation_id AND i.org_id = $1
                    AND i.integration_id = c.integration_id)
            AND EXISTS (SELECT 1 FROM projects p
                WHERE p.id::text = c.factory_project_id AND p.org_id = $1) AS owned_link
        FROM source_control_sessions s
        JOIN factory_project_repositories r ON r.id::text = s.project_repository_id
        JOIN factory_project_source_control_connections c ON c.id::text = r.connection_id
        WHERE s.session_id = $3 AND (c.integration_id = 'github' OR c.integration_id = ANY($4::text[]))
    )
    SELECT CASE WHEN EXISTS (SELECT 1 FROM session) THEN (
        SELECT CASE WHEN org_id IS DISTINCT FROM $1 OR user_id IS DISTINCT FROM $5
                THEN 'Factory session not found'
            WHEN NOT owned_link THEN 'Factory session repository not found'
            WHEN factory_project_id <> $2 OR COALESCE(session_project, factory_project_id) <> $2
                THEN 'Factory session not found'
            END FROM session
    ) ELSE 'Factory session not found' END AS refusal,
    (SELECT integration_id FROM session) AS provider, (SELECT link FROM session) AS link,
    (SELECT branch FROM session) AS branch, (SELECT base_branch FROM session) AS base_branch";

#[derive(sqlx::FromRow)]
struct SourceCheck {
    refusal: Option<String>,
    provider: Option<String>,
    link: Option<String>,
    branch: Option<String>,
    base_branch: Option<String>,
}

struct Start<'a> {
    session: &'a str,
    thread_title: &'a str,
    kickoff_key: &'a str,
    card: &'a str,
    role: &'a str,
    input: Map<String, Value>,
}

enum Verdict {
    Refused(Box<(StatusCode, RunRejection)>),
    Accepted(Box<(SourceSession, Accepted)>),
}

#[derive(Debug, thiserror::Error)]
enum PreflightError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Board(#[from] RegistryError),
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(project)) = path else {
        return error(
            StatusCode::NOT_FOUND,
            "Project not found",
            request.headers(),
        );
    };
    let auth = resolve_request_auth(&request);
    let (parts, body) = request.into_parts();
    let scope = match caller_scope(&storage.pool, auth, parts.extensions.get::<ApiPrincipal>(), &project).await {
        Ok(scope) => scope,
        Err(status) => {
            let message = match status {
                StatusCode::NOT_FOUND => "Project not found",
                StatusCode::UNAUTHORIZED => "Unauthorized",
                StatusCode::FORBIDDEN => "Forbidden",
                _ => "Internal server error",
            };
            return error(status, message, &parts.headers);
        }
    };
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body too large",
            &parts.headers,
        );
    };
    let text = String::from_utf8_lossy(&bytes);
    let Ok(body) = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)) else {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_factory_start",
            &parts.headers,
        );
    };
    let Some(start) = parse_start(&body) else {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_factory_start",
            &parts.headers,
        );
    };
    let verdict = match check_run(&storage.pool, &scope, &start, storage.integrations).await {
        Ok(verdict) => verdict,
        Err(failure) => {
            tracing::error!("Native run start preflight lookup failed: {failure}");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal server error",
                &parts.headers,
            );
        }
    };
    let (source, accepted) = match verdict {
        Verdict::Refused(refusal) => {
            let (status, rejection) = *refusal;
            return native_json(
                status,
                json!({"error":rejection.code,"message":rejection.message}),
                &parts.headers,
            );
        }
        Verdict::Accepted(accepted) => {
            let (source, accepted) = *accepted;
            (source, accepted)
        }
    };
    match super::intake_registry::work_definition_ready(&storage.pool, scope.org_id(), scope.project_key())
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            if let Err(failure) =
                super::intake_registry::registry_snapshot(&storage.pool, scope.org_id(), scope.project_key())
                    .await
            {
                tracing::error!("Native run start board seed failed: {failure}");
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal server error",
                    &parts.headers,
                );
            }
        }
        Err(failure) => {
            tracing::error!("Native run start board lookup failed: {failure}");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal server error",
                &parts.headers,
            );
        }
    }
    let controller = LiveController::new(&storage.pool, Arc::clone(&storage.sessions));
    let request = StartRequest {
        scope: &scope,
        session: start.session,
        thread_title: start.thread_title,
        kickoff_key: start.kickoff_key,
        deferred: None,
        card: Some(start.card),
        expected_binding: None,
        role: start.role,
        skill: None,
        input: &start.input,
        message: None,
    };
    match manual_run_start::start(
        &storage,
        &feed,
        &controller,
        &request,
        &source,
        &accepted,
    )
    .await
    {
        Ok(Started::Prepared(body)) => native_json(StatusCode::ACCEPTED, body, &parts.headers),
        Ok(Started::NotFound) => error(StatusCode::NOT_FOUND, "Work item not found", &parts.headers),
        Ok(Started::Refused(message)) => native_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"error":"start_refused","message":message}),
            &parts.headers,
        ),
        Ok(Started::Superseded) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"internal_error","message":manual_run_start::SUPERSEDED_MESSAGE}),
            &parts.headers,
        ),
        Ok(Started::OlderConflict) => native_json(
            StatusCode::CONFLICT,
            json!({"error":"legacy_run_start_conflict","message":manual_run_start::OLDER_CONFLICT_MESSAGE}),
            &parts.headers,
        ),
        Err(failure) => {
            tracing::error!("Native run start failed: {failure}");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal server error",
                &parts.headers,
            )
        }
    }
}

async fn check_run(
    pool: &PgPool,
    scope: &StoredScope,
    start: &Start<'_>,
    integrations: &[&str],
) -> Result<Verdict, PreflightError> {
    let project = scope.project_key();
    let org = scope.org_id();
    let mut conn = pool.acquire().await?;
    let source = sqlx::query_as::<_, SourceCheck>(SOURCE_CHECK)
        .bind(org)
        .bind(project)
        .bind(start.session)
        .bind(integrations)
        .bind(scope.user_id())
        .fetch_one(&mut *conn)
        .await?;
    if let Some(message) = source.refusal {
        let refusal = if message == "Factory session not found" {
            session_not_found()
        } else {
            internal_refusal(message)
        };
        return Ok(Verdict::Refused(Box::new(refusal)));
    }
    let (Some(provider), Some(link)) = (source.provider, source.link) else {
        return Ok(Verdict::Refused(Box::new(session_not_found())));
    };
    let external_source = start.input.get("externalSource");
    let target = run_target(
        &mut conn,
        org,
        project,
        &provider,
        &link,
        start.card,
    )
    .await?;
    let card = match target {
        RunTarget::Ready(card) => *card,
        RunTarget::Missing => return Ok(Verdict::Refused(Box::new((
            StatusCode::NOT_FOUND,
            RunRejection { code: "work_item_not_found", message: "Work item not found".to_owned() },
        )))),
        RunTarget::Conflict(error) => {
            return Ok(Verdict::Refused(Box::new((StatusCode::CONFLICT, error))));
        }
        RunTarget::BoundRepositoryMissing => {
            return Ok(Verdict::Refused(Box::new(internal_refusal(
                "Factory session repository not found".to_owned(),
            ))));
        }
        RunTarget::Orphan(work_item) => {
            return Ok(Verdict::Refused(Box::new(internal_refusal(format!(
                "Board item {} has no work item {work_item}.",
                start.card
            )))));
        }

    };

    let mut untrusted_checkout =
        external_source.and_then(|source| source["type"].as_str()) == Some("pull-request");
    let externally_authored = match card.stored.as_ref() {
        Some(stored) => {
            if start.role == "review" && stored.has_pull_request {
                untrusted_checkout |=
                    is_pull_request_review(pool, &mut conn, org, project, stored).await?
                        && !is_own_publication(&mut conn, org, project, start.card).await?;
            }
            stored.externally_authored
        }
        None => false,
    };
    if (untrusted_checkout || externally_authored)
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM scarlett_threads \
             WHERE id = $1 AND \"resourceId\" IS DISTINCT FROM $1)",
        )
        .bind(start.session)
        .fetch_one(&mut *conn)
        .await?
    {
        return Ok(Verdict::Refused(Box::new(internal_refusal(format!(
            "Session {} already shares memory with this Factory, so it cannot run untrusted content. Start the run in a new session.",
            start.session
        )))));
    }
    Ok(Verdict::Accepted(Box::new((
        SourceSession {
            owner: scope.user_id().to_owned(),
            link,
            branch: source.branch,
            base_branch: source.base_branch,
        },
        Accepted {
            card,
            untrusted_checkout,
            externally_authored,
        },
    ))))
}

fn internal_refusal(message: String) -> (StatusCode, RunRejection) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        RunRejection {
            code: "internal_error",
            message,
        },
    )
}

fn session_not_found() -> (StatusCode, RunRejection) {
    (
        StatusCode::NOT_FOUND,
        RunRejection {
            code: "session_not_found",
            message: "Factory session not found".to_owned(),
        },
    )
}

pub(super) async fn caller_scope(
    pool: &PgPool,
    auth: Result<super::request_auth::RequestAuth, super::request_auth::RequestAuthError>,
    principal: Option<&ApiPrincipal>,
    project: &str,
) -> Result<StoredScope, StatusCode> {
    if !is_uuid(project) {
        return Err(StatusCode::NOT_FOUND);
    }
    let auth = auth.map_err(|_| StatusCode::UNAUTHORIZED)?;
    let project_id = uuid::Uuid::parse_str(project).map_err(|_| StatusCode::NOT_FOUND)?;
    if auth.project_id.is_some_and(|verified| verified != project_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    if let Some(principal) = principal {
        principal.require_user().map_err(|error| error.status())?;
        ProjectScope::resolve(pool, principal, Some(project)).await.map_err(|error| error.status())?;
    } else {
        let found: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM projects WHERE id = $1 AND org_id = $2)")
            .bind(project_id)
            .bind(&auth.org_id)
            .fetch_one(pool)
            .await
            .map_err(|error| {
                tracing::error!(%error, "Manual dispatch project lookup failed");
                StatusCode::INTERNAL_SERVER_ERROR
            })?;
        if !found {
            return Err(StatusCode::NOT_FOUND);
        }
    }
    Ok(StoredScope::new(auth.org_id, project_id, auth.user_id))
}

fn parse_start(body: &Value) -> Option<Start<'_>> {
    let session = trimmed_uuid(body.get("sessionId")?)?;
    let thread_title = bounded_trimmed(body.get("threadTitle")?, 512)?;
    let kickoff_key = trimmed_uuid(body.get("kickoffKey")?)?;
    let work_item = body.get("workItem")?;
    let card = trimmed_uuid(work_item.get("id")?)?;
    let role = bounded_trimmed(work_item.get("role")?, 32)?;
    Some(Start {
        session,
        thread_title,
        kickoff_key,
        card,
        role,
        input: parse_create(work_item.get("input")?)?,
    })
}

fn trimmed_uuid(value: &Value) -> Option<&str> {
    let value = value.as_str()?.trim_matches(is_whitespace);
    is_uuid(value).then_some(value)
}

fn bounded_trimmed(value: &Value, max: usize) -> Option<&str> {
    let value = value.as_str()?.trim_matches(is_whitespace);
    (!value.is_empty() && value.chars().take(max + 1).count() <= max).then_some(value)
}

fn error(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error":message}), headers)
}
