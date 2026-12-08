//! Validate local run starts before handing accepted source sessions to the controller.

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::original::{self, Original};

use super::factory_intake_registry::RegistryError;
use super::factory_js_text::is_whitespace;
use super::factory_projects::is_uuid;
use super::factory_run_review_scope::is_pull_request_review;
use super::factory_session_repository::{RunRejection, RunTarget, run_target};
use super::factory_work_item_patch_input::parse_create;
use super::factory_work_item_reads::scoped_project_exists;
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

// A session ID selects the provider before project links do. Only the
// connection's provider is checked during lookup; membership comes afterward.
const SOURCE_CHECK: &str = "
    WITH session AS (
        SELECT s.org_id, s.user_id, c.factory_project_id,
            c.integration_id, r.id::text AS link,
            EXISTS (SELECT 1 FROM source_control_installations i
                WHERE i.id::text = c.installation_id AND i.org_id = $1
                    AND i.integration_id = c.integration_id)
            AND EXISTS (SELECT 1 FROM factory_projects p
                WHERE p.id::text = c.factory_project_id AND p.org_id = $1) AS owned_link
        FROM source_control_sessions s
        JOIN factory_project_repositories r ON r.id::text = s.project_repository_id
        JOIN factory_project_source_control_connections c ON c.id::text = r.connection_id
        WHERE s.session_id = $3 AND (c.integration_id = 'github' OR c.integration_id = ANY($4::text[]))
    )
    SELECT CASE WHEN EXISTS (SELECT 1 FROM session) THEN (
        SELECT CASE WHEN org_id IS DISTINCT FROM $1 OR user_id IS DISTINCT FROM $1
                THEN 'Factory session not found'
            WHEN NOT owned_link THEN 'Factory session repository not found'
            WHEN factory_project_id <> $2 THEN 'Factory session does not belong to this project'
            END FROM session
    ) ELSE (
        SELECT CASE count(DISTINCT c.integration_id)
            WHEN 0 THEN 'Factory source control storage is unavailable'
            WHEN 1 THEN 'Factory session not found'
            ELSE 'Factory project has repositories linked through multiple source-control providers.' END
        FROM factory_project_source_control_connections c
        JOIN source_control_installations i ON i.id::text = c.installation_id
            AND i.org_id = $1 AND i.integration_id = c.integration_id
        WHERE c.factory_project_id = $2
            AND (c.integration_id = 'github' OR c.integration_id = ANY($4::text[]))
            AND EXISTS (SELECT 1 FROM factory_project_repositories r WHERE r.connection_id = c.id::text)
    ) END AS refusal,
    (SELECT integration_id FROM session) AS provider, (SELECT link FROM session) AS link";

#[derive(sqlx::FromRow)]
struct SourceCheck {
    refusal: Option<String>,
    provider: Option<String>,
    link: Option<String>,
}

struct Start<'a> {
    session: &'a str,
    card: &'a str,
    role: &'a str,
    input: Map<String, Value>,
}

#[derive(Debug, thiserror::Error)]
enum PreflightError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Board(#[from] RegistryError),
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    // Native preflight requires enabled features; dry-run and disabled-feature
    // modes remain on the shipped route (work-items.js:332-355).
    if !storage.native_features
        || !matches!(original, Original::Disabled)
        || std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run")
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(project)) = path else {
        return error(
            StatusCode::NOT_FOUND,
            "Project not found",
            request.headers(),
        );
    };
    match project_exists(&storage.pool, &project).await {
        Ok(true) => {}
        Ok(false) => {
            return error(
                StatusCode::NOT_FOUND,
                "Project not found",
                request.headers(),
            );
        }
        // The deployed route cannot start a run after its project lookup fails;
        // return its ordinary server error rather than retrying the request.
        Err(failure) => {
            eprintln!("Native run start project lookup failed: {failure}");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal server error",
                request.headers(),
            );
        }
    }
    let (parts, body) = request.into_parts();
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
    match check_run(&storage, &project, start).await {
        Ok(Some((status, rejection))) => {
            return native_json(
                status,
                json!({"error":rejection.code,"message":rejection.message}),
                &parts.headers,
            );
        }
        // Never proceed to the shipped run-start action after a failed native
        // preflight lookup; its route starts only after accepting the request
        // contract and project scope (routes/contracts.js:1574-1581).
        Err(failure) => {
            eprintln!("Native run start preflight lookup failed: {failure}");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal server error",
                &parts.headers,
            );
        }
        Ok(None) => {} // Accepted requests are handed to the shipped start coordinator, whose
                       // prepare operation creates the live session/run state (work-items.js:332-355).
    }
    original::proxy(
        State(original),
        Request::from_parts(parts, Body::from(bytes)),
    )
    .await
}

async fn check_run(
    storage: &ProjectReads,
    project: &str,
    mut start: Start<'_>,
) -> Result<Option<(StatusCode, RunRejection)>, PreflightError> {
    let mut conn = storage.pool.acquire().await?;
    let source = sqlx::query_as::<_, SourceCheck>(SOURCE_CHECK)
        .bind(LOCAL)
        .bind(project)
        .bind(start.session)
        .bind(storage.integrations)
        .fetch_one(&mut *conn)
        .await?;
    if let Some(message) = source.refusal {
        return Ok(Some(internal_refusal(message)));
    }
    let (Some(provider), Some(link)) = (source.provider, source.link) else {
        return Ok(None);
    };
    let source = start.input.remove("externalSource");
    let source = source.as_ref();
    let metadata = start.input.remove("metadata");
    let draft_is_external = externally_authored(source, metadata.as_ref());
    let card = match run_target(
        &mut conn,
        &storage.split_window,
        project,
        &provider,
        &link,
        start.card,
        metadata,
    )
    .await?
    {
        RunTarget::Ready(card) => card,
        RunTarget::Conflict(error) => return Ok(Some((StatusCode::CONFLICT, error))),
        RunTarget::BoundRepositoryMissing => {
            return Ok(Some(internal_refusal(
                "Factory session repository not found".to_owned(),
            )));
        }
        RunTarget::MissingWorkItem {
            board_id,
            work_item_id,
        } => {
            return Ok(Some(internal_refusal(format!(
                "Board item {board_id} has no work item {work_item_id}."
            ))));
        }
    };

    let mut untrusted = source.and_then(|source| source["type"].as_str()) == Some("pull-request");
    if let Some(card) = card {
        if start.role == "review" && card.has_pull_request {
            let Some(review) = is_pull_request_review(&mut conn, LOCAL, project, &card).await?
            else {
                return Ok(None);
            };
            untrusted |= review;
        }
        untrusted |= card.externally_authored;
    } else {
        untrusted |= draft_is_external;
    }
    if untrusted
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM mastra_threads \
             WHERE id = $1 AND \"resourceId\" IS DISTINCT FROM $1)",
        )
        .bind(start.session)
        .fetch_one(&mut *conn)
        .await?
    {
        return Ok(Some(internal_refusal(format!(
            "Session {} already shares memory with this Factory, so it cannot run untrusted content. Start the run in a new session.",
            start.session
        ))));
    }
    Ok(None)
}

fn externally_authored(source: Option<&Value>, metadata: Option<&Value>) -> bool {
    let Some(source) = source else {
        return false;
    };
    let external = match source["integrationId"].as_str() {
        Some("gitlab") => true,
        Some("github") => source["type"] != "dependabot-alert",
        _ => false,
    };
    external
        && !metadata.is_some_and(|metadata| {
            metadata["authorTrusted"] == true || metadata["factoryAuthored"] == true
        })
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

async fn project_exists(pool: &PgPool, project: &str) -> Result<bool, sqlx::Error> {
    if !is_uuid(project) {
        return Ok(false);
    }
    let mut connection = pool.acquire().await?;
    scoped_project_exists(&mut connection, LOCAL, project).await
}

fn parse_start(body: &Value) -> Option<Start<'_>> {
    let session = trimmed_uuid(body.get("sessionId")?)?;
    bounded_trimmed(body.get("threadTitle")?, 512)?;
    trimmed_uuid(body.get("kickoffKey")?)?;
    let work_item = body.get("workItem")?;
    let card = trimmed_uuid(work_item.get("id")?)?;
    let role = bounded_trimmed(work_item.get("role")?, 32)?;
    Some(Start {
        session,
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
