//! Validate local run starts before handing accepted source sessions to the controller.

use std::sync::Arc;

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::original::{self, Original};

use super::factory_feed_events::Feed;
use super::factory_intake_registry::RegistryError;
use super::factory_js_text::is_whitespace;
use super::factory_manual_run_start::{
    self, Accepted, LiveController, SourceSession, StartRequest, Started,
};
use super::factory_metrics_storage::SplitWindow;
use super::factory_projects::is_uuid;
use super::factory_run_review_scope::is_pull_request_review;
use super::factory_session_repository::{RunRejection, RunTarget, run_target};
use super::factory_work_item_patch_input::parse_create;
use super::factory_work_item_reads::scoped_project_exists;
use super::factory_work_item_split_migration::copy_legacy_card_on;
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

// A session ID selects the provider before project links do. Only the
// connection's provider is checked during lookup; membership comes afterward.
const SOURCE_CHECK: &str = "
    WITH session AS (
        SELECT s.org_id, s.user_id, c.factory_project_id,
            c.integration_id, r.id::text AS link, s.branch, s.base_branch,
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

/// The preflight outcome: a refusal answered natively, the shipped route for legacy or
/// orphan cards, or an accepted source and card for the native start.
enum Verdict {
    Refused(Box<(StatusCode, RunRejection)>),
    Proxy,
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
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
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
<<<<<<< HEAD
    let verdict = match check_run(
        &storage.pool,
        &storage.split_window,
        &project,
        &start,
        storage.integrations,
    )
    .await
    {
=======
    let verdict = match check_run(&storage, &project, &start).await {
>>>>>>> origin/main
        Ok(verdict) => verdict,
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
        Verdict::Proxy => {
            return original::proxy(
                State(original),
                Request::from_parts(parts, Body::from(bytes)),
            )
            .await;
        }
        Verdict::Accepted(accepted) => {
            let (source, accepted) = *accepted;
            (source, accepted)
        }
    };
    // The shipped start seeds the Work board on its first board load (project-boards.js
    // #seed). The native start performs that same load, then continues the start.
    match super::factory_intake_registry::work_definition_ready(&storage.pool, LOCAL, &project)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            if let Err(failure) =
                super::factory_intake_registry::registry_snapshot(&storage.pool, LOCAL, &project)
                    .await
            {
                eprintln!("Native run start board seed failed: {failure}");
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal server error",
                    &parts.headers,
                );
            }
        }
        Err(failure) => {
            eprintln!("Native run start board lookup failed: {failure}");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal server error",
                &parts.headers,
            );
        }
    }
    let controller = LiveController::new(&storage.pool, Arc::clone(&storage.sessions));
    let request = StartRequest {
        project: &project,
        session: start.session,
        thread_title: start.thread_title,
        kickoff_key: start.kickoff_key,
        card: Some(start.card),
        expected_binding: None,
        role: start.role,
        input: &start.input,
    };
    match factory_manual_run_start::start(
        &storage,
        &storage.split_window,
        &feed,
        &controller,
        &request,
        &source,
        &accepted,
    )
    .await
    {
        Ok(Started::Prepared(body)) => native_json(StatusCode::ACCEPTED, body, &parts.headers),
        Ok(Started::Refused(message)) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"internal_error","message":message}),
            &parts.headers,
        ),
        Ok(Started::Superseded) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"internal_error","message":factory_manual_run_start::SUPERSEDED_MESSAGE}),
            &parts.headers,
        ),
        Err(failure) => {
            eprintln!("Native run start failed: {failure}");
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
    window: &SplitWindow,
    project: &str,
    start: &Start<'_>,
) -> Result<Verdict, PreflightError> {
<<<<<<< HEAD
    let mut conn = pool.acquire().await?;
=======
    let mut conn = storage.pool.acquire().await?;
>>>>>>> origin/main
    let source = sqlx::query_as::<_, SourceCheck>(SOURCE_CHECK)
        .bind(LOCAL)
        .bind(project)
        .bind(start.session)
        .bind(integrations)
        .fetch_one(&mut *conn)
        .await?;
    if let Some(message) = source.refusal {
        return Ok(Verdict::Refused(Box::new(internal_refusal(message))));
    }
    let (Some(provider), Some(link)) = (source.provider, source.link) else {
        return Ok(Verdict::Proxy);
    };
    // The coordinator reads these from the request as-is (start-coordinator.js:139-168).
    let external_source = start.input.get("externalSource");
    let metadata = start.input.get("metadata");
    let draft_is_external = externally_authored(external_source, metadata);
    let mut target = run_target(
        &mut conn,
<<<<<<< HEAD
        window,
=======
        &storage.split_window,
>>>>>>> origin/main
        project,
        &provider,
        &link,
        start.card,
<<<<<<< HEAD
        metadata.cloned(),
=======
        metadata,
>>>>>>> origin/main
        false,
    )
    .await?;
    // cards.js:143-164: a legacy card is copied, then read again; a declined copy stays absent.
    if matches!(target, RunTarget::Legacy) {
        copy_legacy_card_on(&mut conn, window, LOCAL, start.card).await?;
        target = run_target(
            &mut conn,
            window,
            project,
            &provider,
            &link,
            start.card,
            metadata.cloned(),
            true,
        )
        .await?;
    }
    let card = match target {
        RunTarget::Ready(card) => card,
        RunTarget::Conflict(error) => {
            return Ok(Verdict::Refused(Box::new((StatusCode::CONFLICT, error))));
        }
        RunTarget::BoundRepositoryMissing => {
            return Ok(Verdict::Refused(Box::new(internal_refusal(
                "Factory session repository not found".to_owned(),
            ))));
        }
        RunTarget::MissingWorkItem {
            board_id,
            work_item_id,
        } => {
            return Ok(Verdict::Refused(Box::new(internal_refusal(format!(
                "Board item {board_id} has no work item {work_item_id}."
            )))));
        }
        RunTarget::Legacy => {
            return Err(sqlx::Error::Protocol(
                "legacy card is still unresolved after the copy".into(),
            )
            .into());
        }
    };

    let mut untrusted_checkout =
        external_source.and_then(|source| source["type"].as_str()) == Some("pull-request");
    let externally_authored = match card.stored.as_ref() {
        Some(stored) => {
            if start.role == "review" && stored.has_pull_request {
                untrusted_checkout |=
                    is_pull_request_review(&storage.pool, &mut conn, LOCAL, project, stored)
                        .await?;
            }
            stored.externally_authored
        }
        None => draft_is_external,
    };
    if (untrusted_checkout || externally_authored)
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM mastra_threads \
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
