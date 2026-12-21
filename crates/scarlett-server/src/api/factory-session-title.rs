use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgConnection;

use super::factory_session_title_generate::normalize_session_title;
use super::factory_session_title_threads::{Session, newest_namable_thread};
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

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
    WHERE s.session_id = $1 AND c.integration_id = ANY($2) AND s.org_id = $3 AND s.user_id = $3 \
    FOR UPDATE OF s";

const RENAME_THREAD: &str = r#"UPDATE scarlett_threads SET title = $2,
    metadata = (CASE WHEN jsonb_typeof(metadata::jsonb) = 'object' THEN metadata::jsonb
                    ELSE '{}'::jsonb END) || jsonb_build_object('titlePinned', true),
    "updatedAt" = stamp.now AT TIME ZONE 'UTC', "updatedAtZ" = stamp.now
    FROM (SELECT date_trunc('milliseconds', clock_timestamp()) AS now) stamp
    WHERE id = $1
      AND (title IS DISTINCT FROM $2
           OR (CASE WHEN jsonb_typeof(metadata::jsonb) = 'object' THEN metadata::jsonb
                    ELSE '{}'::jsonb END)->'titlePinned' IS DISTINCT FROM 'true'::jsonb)"#;

const RENAME_SESSION: &str = "UPDATE source_control_sessions SET title = $2, \\
    updated_at = date_trunc('milliseconds', clock_timestamp()) \\
    WHERE session_id = $1 AND title IS DISTINCT FROM $2";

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
