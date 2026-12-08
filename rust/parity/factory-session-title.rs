//! Manual naming for persisted source-control sessions. Live naming stays with the controller.

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::{Acquire, PgPool};

use super::factory_js_text::is_whitespace;
use super::factory_message_ui::to_aiv4_ui_messages;
use super::factory_request_auth::{RequestAuth, RequestAuthError, resolve_request_auth};
use super::factory_session_title_generate::{
    TitleMessage, format_messages_for_title, generated_title, normalize_session_title,
};
use super::factory_session_title_threads::{Session, newest_namable_thread};
use super::{Original, ProjectReads, native_json, original};
use mastra_pg::mastra_memory::{self, Order};
use mastra_pg::memory_threads;

const BODY_LIMIT: usize = 4_718_592;
const TITLE_LIMIT: usize = 80;
const TITLE_WINDOW: i64 = 20;

#[derive(sqlx::FromRow)]
struct Ownership {
    factory_project_id: Option<String>,
    branch: Option<String>,
    origin_session_id: Option<String>,
    visibility: String,
}

const OWNED_SESSION: &str = "SELECT s.factory_project_id, s.branch, s.origin_session_id, \
    CASE WHEN s.visibility = 'private' THEN 'private' ELSE 'org' END AS visibility \
    FROM source_control_sessions s \
    JOIN factory_project_repositories l ON l.id = s.project_repository_id::uuid \
    JOIN factory_project_source_control_connections c ON c.id = l.connection_id::uuid \
    WHERE s.session_id = $1 AND c.integration_id = ANY($2) AND s.org_id = $3 AND s.user_id = $4 \
    FOR UPDATE OF s";

// The PostgreSQL memory store merges object metadata and replaces other JSON types.
// A single UPDATE merges against the locked row, including concurrent metadata edits.
const PIN_THREAD: &str = r#"UPDATE mastra_threads SET title = $2,
    metadata = (CASE WHEN jsonb_typeof(metadata::jsonb) = 'object' THEN metadata::jsonb
                    ELSE '{}'::jsonb END) || '{"titlePinned":true}'::jsonb,
    "updatedAt" = stamp.now, "updatedAtZ" = stamp.now
    FROM (SELECT date_trunc('milliseconds', clock_timestamp()) AS now) stamp
    WHERE id = $1"#;

const RENAME_SESSION: &str = "UPDATE source_control_sessions SET title = $2, \
    updated_at = date_trunc('milliseconds', clock_timestamp()) WHERE session_id = $1";

fn session_of<'a>(session_id: &'a str, row: &'a Ownership, scope: &'a RequestAuth) -> Session<'a> {
    Session {
        id: session_id,
        org: scope.org_id.as_str(),
        user: scope.user_id.as_str(),
        project: row.factory_project_id.as_deref(),
        branch: row.branch.as_deref(),
        origin_session: row.origin_session_id.as_deref(),
        visibility: &row.visibility,
    }
}

enum Generation {
    NotOwned,
    NoConversation,
    HasThread,
}

// Read-only gate for the model-backed title: ownership, then the newest namable thread. The
// transaction only exists for the row lock; dropping it rolls back.
async fn generation_gate(
    pool: &PgPool,
    scope: &RequestAuth,
    session_id: &str,
    integrations: &[&str],
) -> Result<Generation, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let Some(row) = sqlx::query_as::<_, Ownership>(OWNED_SESSION)
        .bind(session_id)
        .bind(integrations)
        .bind(scope.org_id.as_str())
        .bind(scope.user_id.as_str())
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Generation::NotOwned);
    };
    let thread = newest_namable_thread(&mut tx, &session_of(session_id, &row, scope)).await?;
    Ok(if thread.is_some() {
        Generation::HasThread
    } else {
        Generation::NoConversation
    })
}

enum Rename {
    Done,
    NotOwned,
    NoConversation,
}

async fn rename(
    pool: &PgPool,
    scope: &RequestAuth,
    session_id: &str,
    title: &str,
    integrations: &[&str],
) -> Result<Rename, sqlx::Error> {
    // The row lock serializes renames by session without holding a second pool connection.
    let mut tx = pool.begin().await?;
    let Some(row) = sqlx::query_as::<_, Ownership>(OWNED_SESSION)
        .bind(session_id)
        .bind(integrations)
        .bind(scope.org_id.as_str())
        .bind(scope.user_id.as_str())
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Rename::NotOwned);
    };
    let session = session_of(session_id, &row, scope);
    let Some(thread_id) = newest_namable_thread(&mut tx, &session).await? else {
        return Ok(Rename::NoConversation);
    };
    if sqlx::query(PIN_THREAD)
        .bind(&thread_id)
        .bind(title)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        == 0
    {
        return Err(sqlx::Error::RowNotFound);
    }

    // Mastra pins the thread first. A failure writing the sidebar title does not undo it.
    let mut sidebar = tx.begin().await?;
    let outcome = sqlx::query(RENAME_SESSION)
        .bind(session_id)
        .bind(title)
        .execute(&mut *sidebar)
        .await;
    if outcome.is_ok() {
        sidebar.commit().await?;
    } else {
        sidebar.rollback().await?;
    }
    tx.commit().await?;
    outcome?;
    Ok(Rename::Done)
}

fn read_title(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let body: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).ok()?;
    let title = body.get("title")?.as_str()?;
    let mut normalized = String::with_capacity(title.len().min(TITLE_LIMIT * 4));
    let mut size = 0;
    let mut gap = false;
    for c in title.chars() {
        if is_whitespace(c) {
            gap = true;
            continue;
        }
        if gap && size != 0 {
            // A separator as the 80th character is trimmed after truncation.
            if size == TITLE_LIMIT - 1 {
                break;
            }
            normalized.push(' ');
            size += 1;
        }
        normalized.push(c);
        size += 1;
        if size == TITLE_LIMIT {
            break;
        }
        gap = false;
    }
    (!normalized.is_empty()).then_some(normalized)
}

const RENAME_UNAVAILABLE: &str = "Renaming sessions is not available on this server.";
const SESSIONS_UNAVAILABLE: &str = "Sessions are not available on this server.";
const OWNED_SESSION_EXISTS: &str = "SELECT EXISTS (SELECT 1 FROM source_control_sessions \
    WHERE session_id = $1 AND org_id = $2 AND user_id = $3)";

fn internal_error(error: &sqlx::Error, headers: &HeaderMap) -> Response {
    eprintln!("Native session title failed: {error}");
    let message = error
        .as_database_error()
        .map_or_else(|| error.to_string(), |cause| cause.message().to_owned());
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "internal_error", "message": message}),
        headers,
    )
}

// source-control-sessions.js:695-701 checks ownership before the title service: a missing or
// foreign session is 404 whichever way the service is configured.
async fn unavailable(
    pool: &PgPool,
    scope: &RequestAuth,
    session_id: &str,
    headers: &HeaderMap,
    message: &str,
) -> Response {
    match sqlx::query_scalar::<_, bool>(OWNED_SESSION_EXISTS)
        .bind(session_id)
        .bind(scope.org_id.as_str())
        .bind(scope.user_id.as_str())
        .fetch_one(pool)
        .await
    {
        Ok(true) => native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": message}),
            headers,
        ),
        Ok(false) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Session not found"}),
            headers,
        ),
        Err(error) => internal_error(&error, headers),
    }
}

/// The last 20 messages of a thread, oldest first, as the title transcript formats them.
/// `Err(NoUserMessage)` when the window holds no user message to name the session from.
pub(super) async fn title_transcript(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<String, TitleError> {
    let mut messages =
        mastra_memory::list_messages(pool, thread_id, resource_id, 0, TITLE_WINDOW, Order::Desc)
            .await
            .map_err(TitleError::Memory)?;
    messages.reverse();
    let parsed: Vec<TitleMessage> = to_aiv4_ui_messages(&messages)
        .iter()
        .map(title_message)
        .collect();
    if !parsed.iter().any(|message| message.role == "user") {
        return Err(TitleError::NoUserMessage);
    }
    Ok(format_messages_for_title(&parsed))
}

fn title_message(message: &Value) -> TitleMessage {
    TitleMessage {
        role: message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        content: message
            .get("content")
            .and_then(Value::as_str)
            .map(str::to_owned),
        parts: message
            .get("parts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    }
}

/// The model's reply, cleaned and capped the way the sidebar stores titles. An empty result is
/// `Err(EmptyTitle)`.
pub(super) fn title_from_reply(raw: &str) -> Result<String, TitleError> {
    normalize_session_title(&generated_title(raw)).ok_or(TitleError::EmptyTitle)
}

/// Pins the generated title on the thread (`titlePinned: false`, so later renames stay manual),
/// then writes the sidebar title.
pub(super) async fn save_generated_title(
    pool: &PgPool,
    session_id: &str,
    thread_id: &str,
    title: &str,
) -> Result<(), TitleError> {
    memory_threads::update_thread(
        pool,
        thread_id,
        Some(title),
        Some(&json!({"titlePinned": false})),
        None,
    )
    .await
    .map_err(TitleError::Thread)?;
    sqlx::query(RENAME_SESSION)
        .bind(session_id)
        .bind(title)
        .execute(pool)
        .await
        .map_err(TitleError::Store)?;
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub(super) enum TitleError {
    #[error("This conversation has no message to name it from yet.")]
    NoUserMessage,
    #[error("The model returned an empty title. Try again.")]
    EmptyTitle,
    #[error("memory read failed: {0}")]
    Memory(mastra_pg::mastra_memory::MemoryError),
    #[error("thread write failed: {0}")]
    Thread(mastra_pg::memory_threads::MemoryThreadError),
    #[error("session title write failed: {0}")]
    Store(sqlx::Error),
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let scope = match resolve_request_auth(&request) {
        Ok(scope) => scope,
        Err(RequestAuthError::AuthRequired) => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error": "unauthorized", "reason": "auth_required"}),
                request.headers(),
            );
        }
        Err(RequestAuthError::OrgRequired) => {
            return native_json(
                StatusCode::FORBIDDEN,
                json!({"error": "organization_required", "message": "Source-control sessions require an organization."}),
                request.headers(),
            );
        }
    };
    let Ok(Path(id)) = path else {
        // source-control-sessions.js:697-700 returns this missing session as 404.
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Session not found"}),
            request.headers(),
        );
    };
    let (parts, body) = request.into_parts();
    if parts.method == Method::POST {
        // source-control-sessions.js:730-761: an owned session without a controller is 503, a
        // missing conversation is 409, and an existing thread goes to the original generator.
        let Some(integrations) = storage.cold_session_integrations else {
            return unavailable(
                &storage.pool,
                &scope,
                &id,
                &parts.headers,
                SESSIONS_UNAVAILABLE,
            )
            .await;
        };
        return match generation_gate(&storage.pool, &scope, &id, integrations).await {
            Ok(Generation::NotOwned) => native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                &parts.headers,
            ),
            Ok(Generation::NoConversation) => native_json(
                StatusCode::CONFLICT,
                json!({"error":"This session has no conversation to name yet."}),
                &parts.headers,
            ),
            Ok(Generation::HasThread) => {
                original::proxy(State(original), Request::from_parts(parts, body)).await
            }
            Err(error) => internal_error(&error, &parts.headers),
        };
    }
    let reply = |status, error| native_json(status, json!({"error": error}), &parts.headers);
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return reply(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    };
    let Some(title) = read_title(&bytes) else {
        return reply(StatusCode::BAD_REQUEST, "Enter a title for the session.");
    };
    let Some(integrations) = storage.cold_session_integrations else {
        return unavailable(
            &storage.pool,
            &scope,
            &id,
            &parts.headers,
            RENAME_UNAVAILABLE,
        )
        .await;
    };
    match rename(&storage.pool, &scope, &id, &title, integrations).await {
        Ok(Rename::Done) => native_json(StatusCode::OK, json!({"title": title}), &parts.headers),
        Ok(Rename::NotOwned) => reply(StatusCode::NOT_FOUND, "Session not found"),
        Ok(Rename::NoConversation) => reply(
            StatusCode::CONFLICT,
            "This session has no conversation to name yet.",
        ),
        Err(error) => internal_error(&error, &parts.headers),
    }
}
