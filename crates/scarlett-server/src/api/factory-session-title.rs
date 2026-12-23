use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgConnection;

use super::factory_session_title_generate::{
    TitleGenerationError, generate_session_title, normalize_session_title,
};
use super::factory_session_title_threads::{Session, newest_namable_thread};
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;
const MAX_TITLE_MESSAGES: i64 = 32;
const MAX_TITLE_MESSAGE_BYTES: i64 = 4096;
const MAX_TITLE_TRANSCRIPT_BYTES: usize = 32 * 1024;

#[derive(sqlx::FromRow)]
struct Ownership {
    factory_project_id: Option<String>,
    branch: Option<String>,
    origin_session_id: Option<String>,
    visibility: String,
}

#[derive(sqlx::FromRow)]
struct TitleContext {
    resource_id: Option<String>,
    title: Option<String>,
    metadata: Value,
}

#[derive(sqlx::FromRow)]
struct TranscriptMessage {
    role: String,
    content: String,
}

const OWNED_SESSION: &str = "SELECT s.factory_project_id, s.branch, s.origin_session_id, \
    CASE WHEN s.visibility = 'private' THEN 'private' ELSE 'org' END AS visibility \
    FROM source_control_sessions s \
    JOIN factory_project_repositories l ON l.id = s.project_repository_id::uuid \
    JOIN factory_project_source_control_connections c ON c.id = l.connection_id::uuid \
    WHERE s.session_id = $1 AND c.integration_id = ANY($2) AND s.org_id = $3 AND s.user_id = $3 \
    FOR UPDATE OF s";

const GENERATED_TITLE_THREAD: &str = r#"UPDATE scarlett_threads SET title = $2,
    metadata = (CASE WHEN jsonb_typeof(metadata::jsonb) = 'object' THEN metadata::jsonb
                    ELSE '{}'::jsonb END) - 'titlePinned',
    "updatedAt" = stamp.now AT TIME ZONE 'UTC', "updatedAtZ" = stamp.now
    FROM (SELECT date_trunc('milliseconds', clock_timestamp()) AS now) stamp
    WHERE id = $1 AND (title IS DISTINCT FROM $2 OR metadata::jsonb ? 'titlePinned')"#;

const RENAME_THREAD: &str = r#"UPDATE scarlett_threads SET title = $2,
    metadata = (CASE WHEN jsonb_typeof(metadata::jsonb) = 'object' THEN metadata::jsonb
                    ELSE '{}'::jsonb END) || jsonb_build_object('titlePinned', true),
    "updatedAt" = stamp.now AT TIME ZONE 'UTC', "updatedAtZ" = stamp.now
    FROM (SELECT date_trunc('milliseconds', clock_timestamp()) AS now) stamp
    WHERE id = $1
      AND (title IS DISTINCT FROM $2
           OR (CASE WHEN jsonb_typeof(metadata::jsonb) = 'object' THEN metadata::jsonb
                    ELSE '{}'::jsonb END)->'titlePinned' IS DISTINCT FROM 'true'::jsonb)"#;

const RENAME_SESSION: &str = r#"UPDATE source_control_sessions SET title = $2,
    updated_at = date_trunc('milliseconds', clock_timestamp())
    WHERE session_id = $1 AND title IS DISTINCT FROM $2"#;

fn session_of<'a>(session_id: &'a str, row: &'a Ownership) -> Session<'a> {
    Session {
        id: session_id,
        org: LOCAL,
        user: LOCAL,
        project: row.factory_project_id.as_deref(),
        branch: row.branch.as_deref(),
        origin_session: row.origin_session_id.as_deref(),
        visibility: &row.visibility,
    }
}

type Reply = (StatusCode, Value);
fn error(status: StatusCode, message: &str) -> Reply {
    (status, json!({"error":message}))
}

fn storage_error(error: sqlx::Error) -> Reply {
    let message = error
        .as_database_error()
        .map_or_else(|| error.to_string(), |cause| cause.message().to_owned());
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"internal_error","message":message}),
    )
}

async fn target(conn: &mut PgConnection, id: &str, integrations: &[&str]) -> Result<String, Reply> {
    let row = sqlx::query_as::<_, Ownership>(OWNED_SESSION)
        .bind(id)
        .bind(integrations)
        .bind(LOCAL)
        .fetch_optional(&mut *conn)
        .await
        .map_err(storage_error)?
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "Session not found"))?;
    let thread = newest_namable_thread(conn, &session_of(id, &row))
        .await
        .map_err(storage_error)?
        .ok_or_else(|| {
            error(
                StatusCode::CONFLICT,
                "This session has no conversation to name yet.",
            )
        })?;
    Ok(thread)
}

async fn generated_context(
    storage: &ProjectReads,
    id: &str,
) -> Result<(String, String, Option<String>, Value, String), Reply> {
    let mut tx = storage.pool.begin().await.map_err(storage_error)?;
    let thread = target(&mut tx, id, storage.integrations).await?;
    let context = sqlx::query_as::<_, TitleContext>(
        r#"SELECT "resourceId" AS resource_id, title,
                  CASE WHEN jsonb_typeof(metadata::jsonb) = 'object' THEN metadata::jsonb ELSE '{}'::jsonb END AS metadata
           FROM scarlett_threads WHERE id = $1"#,
    )
    .bind(&thread)
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage_error)?
    .ok_or_else(|| error(StatusCode::CONFLICT, "This session has no conversation to name yet."))?;
    let Some(resource) = context
        .resource_id
        .as_deref()
        .filter(|value| !value.is_empty())
    else {
        return Err(error(
            StatusCode::CONFLICT,
            "This session has no conversation to name yet.",
        ));
    };
    let rows = sqlx::query_as::<_, TranscriptMessage>(
        r#"SELECT role, content FROM scarlett_messages
           WHERE thread_id = $1 AND role IN ('user', 'assistant')
             AND octet_length(content) <= $2
           ORDER BY COALESCE("createdAtZ", "createdAt") DESC NULLS LAST, id DESC
           LIMIT $3"#,
    )
    .bind(&thread)
    .bind(MAX_TITLE_MESSAGE_BYTES)
    .bind(MAX_TITLE_MESSAGES)
    .fetch_all(&mut *tx)
    .await
    .map_err(storage_error)?;
    let transcript = conversation_transcript(&rows);
    if transcript.is_empty() {
        return Err(error(
            StatusCode::CONFLICT,
            "This session has no conversation to name yet.",
        ));
    }
    tx.commit().await.map_err(storage_error)?;
    Ok((
        thread,
        resource.to_owned(),
        context.title,
        context.metadata,
        transcript,
    ))
}

fn conversation_transcript(rows: &[TranscriptMessage]) -> String {
    let mut selected = Vec::with_capacity(rows.len());
    let mut selected_bytes = 0usize;
    for row in rows {
        let Some(text) = transcript_message_text(row) else {
            continue;
        };
        let prefix_bytes = if row.role == "user" { 6 } else { 11 };
        let message_bytes = text.len().saturating_add(prefix_bytes);
        let total = selected_bytes
            .saturating_add(message_bytes)
            .saturating_add(usize::from(!selected.is_empty()));
        if total > MAX_TITLE_TRANSCRIPT_BYTES {
            break;
        }
        selected_bytes = total;
        selected.push((row.role.as_str(), text));
    }
    selected.reverse();
    let mut transcript = String::with_capacity(selected_bytes);
    for (role, text) in selected {
        append_transcript_message(&mut transcript, role, &text);
    }
    transcript
}

fn transcript_message_text(row: &TranscriptMessage) -> Option<String> {
    match serde_json::from_str::<Value>(&row.content) {
        Ok(Value::String(text)) => (!text.trim().is_empty()).then_some(text),
        Ok(content) => {
            let mut text = String::new();
            if let Some(parts) = content.get("parts").and_then(Value::as_array) {
                for part in parts {
                    if part["type"] == "text"
                        && let Some(value) = part["text"].as_str()
                    {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(value);
                    }
                }
            }
            if text.is_empty()
                && let Some(value) = content.get("content").and_then(Value::as_str)
            {
                text.push_str(value);
            }
            (!text.trim().is_empty()).then_some(text)
        }
        Err(_) => (!row.content.trim().is_empty()).then(|| row.content.clone()),
    }
}

fn append_transcript_message(transcript: &mut String, role: &str, content: &str) {
    if !transcript.is_empty() {
        transcript.push('\n');
    }
    transcript.push_str(if role == "user" {
        "User: "
    } else {
        "Assistant: "
    });
    transcript.push_str(content);
}

async fn persist_generated(
    storage: &ProjectReads,
    id: &str,
    thread: &str,
    expected_title: Option<&str>,
    expected_pinned: bool,
    title: &str,
) -> Result<Reply, Reply> {
    let mut tx = storage.pool.begin().await.map_err(storage_error)?;
    let current_thread = target(&mut tx, id, storage.integrations).await?;
    if current_thread != thread {
        return Err(error(
            StatusCode::CONFLICT,
            "The conversation changed while its title was being generated.",
        ));
    }
    let current_title = sqlx::query_as::<_, TitleContext>(
        r#"SELECT "resourceId" AS resource_id, title,
                  CASE WHEN jsonb_typeof(metadata::jsonb) = 'object' THEN metadata::jsonb ELSE '{}'::jsonb END AS metadata
           FROM scarlett_threads WHERE id = $1 FOR UPDATE"#,
    )
    .bind(thread)
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage_error)?
    .ok_or_else(|| storage_error(sqlx::Error::RowNotFound))?;
    if current_title.title.as_deref() != expected_title
        || (current_title.metadata["titlePinned"] == true) != expected_pinned
    {
        return Err(error(
            StatusCode::CONFLICT,
            "The conversation title changed while it was being generated.",
        ));
    }
    let updated_thread = sqlx::query(GENERATED_TITLE_THREAD)
        .bind(thread)
        .bind(title)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?
        .rows_affected();
    if updated_thread == 0 {
        let thread_exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM scarlett_threads WHERE id = $1)",
        )
        .bind(thread)
        .fetch_one(&mut *tx)
        .await
        .map_err(storage_error)?;
        if !thread_exists {
            return Err(storage_error(sqlx::Error::RowNotFound));
        }
    }
    sqlx::query(RENAME_SESSION)
        .bind(id)
        .bind(title)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;
    tx.commit().await.map_err(storage_error)?;
    Ok((StatusCode::OK, json!({"title":title})))
}

const TITLE_GENERATION_FAILURE: &str = "The configured title provider could not generate a title.";

fn generation_failure_response() -> Reply {
    (
        StatusCode::BAD_GATEWAY,
        json!({"error":TITLE_GENERATION_FAILURE}),
    )
}

fn generation_error(failure: TitleGenerationError) -> Reply {
    match failure {
        TitleGenerationError::Storage(error) => storage_error(error),
        TitleGenerationError::Credential(credential) => match credential {
            super::factory_model_credential_reads::CredentialReadError::Storage(error) => {
                storage_error(error)
            }
            _ => error(
                StatusCode::SERVICE_UNAVAILABLE,
                "The configured title credential is unavailable.",
            ),
        },
        TitleGenerationError::Provider => (
            StatusCode::BAD_GATEWAY,
            json!({"error":TITLE_GENERATION_FAILURE}),
        ),
        TitleGenerationError::MissingCredential(message) => {
            (StatusCode::SERVICE_UNAVAILABLE, json!({"error":message}))
        }
        TitleGenerationError::Unavailable => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "No supported title model is configured for this session.",
        ),
    }
}

pub(super) async fn generate(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let (parts, _) = request.into_parts();
    let reply = |(status, value)| native_json(status, value, &parts.headers);
    let Ok(Path(id)) = path else {
        return reply(error(StatusCode::NOT_FOUND, "Session not found"));
    };
    let (thread, resource, original_title, metadata, transcript) =
        match generated_context(&storage, &id).await {
            Ok(context) => context,
            Err(result) => return reply(result),
        };
    let title =
        match generate_session_title(&storage, &id, &thread, &resource, &metadata, &transcript)
            .await
        {
            Ok(Some(title)) => title,
            Ok(None) => {
                return reply(generation_failure_response());
            }
            Err(error) => return reply(generation_error(error)),
        };
    let Some(title) = normalize_session_title(&title) else {
        return reply(generation_failure_response());
    };
    let expected_pinned = metadata["titlePinned"] == true;
    match persist_generated(
        &storage,
        &id,
        &thread,
        original_title.as_deref(),
        expected_pinned,
        &title,
    )
    .await
    {
        Ok(result) | Err(result) => reply(result),
    }
}

async fn rename(storage: &ProjectReads, id: &str, title: String) -> Result<Reply, Reply> {
    let mut tx = storage.pool.begin().await.map_err(storage_error)?;
    let thread = target(&mut tx, id, storage.integrations).await?;
    let updated_thread = sqlx::query(RENAME_THREAD)
        .bind(&thread)
        .bind(&title)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?
        .rows_affected();
    if updated_thread == 0 {
        let thread_exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM scarlett_threads WHERE id = $1)",
        )
        .bind(&thread)
        .fetch_one(&mut *tx)
        .await
        .map_err(storage_error)?;
        if !thread_exists {
            return Err(storage_error(sqlx::Error::RowNotFound));
        }
    }

    sqlx::query(RENAME_SESSION)
        .bind(id)
        .bind(&title)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;
    tx.commit().await.map_err(storage_error)?;
    Ok((StatusCode::OK, json!({"title":title})))
}

fn read_title(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let body: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).ok()?;
    normalize_session_title(body.get("title")?.as_str()?)
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let reply = |(status, value)| native_json(status, value, &parts.headers);
    let Ok(Path(id)) = path else {
        return reply(error(StatusCode::NOT_FOUND, "Session not found"));
    };
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return reply(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body too large",
        ));
    };
    let Some(title) = read_title(&bytes) else {
        return reply(error(
            StatusCode::BAD_REQUEST,
            "Enter a title for the session.",
        ));
    };
    let result = rename(&storage, &id, title)
        .await
        .unwrap_or_else(std::convert::identity);
    reply(result)
}
