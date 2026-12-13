use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

use super::factory_mastra_api_agent_controller::TurnRuntime;
use factory_turn::controller_title::ControllerTitle;
use factory_turn::turn_wire::WireKind;
use tokio::sync::Mutex as AsyncMutex;

#[path = "factory-session-title-transcript.rs"]
mod transcript;

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::{Acquire, PgConnection};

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
    version: String,
}

const OWNED_SESSION: &str = "SELECT s.xmin::text AS version, s.factory_project_id, s.branch, s.origin_session_id, \
    CASE WHEN s.visibility = 'private' THEN 'private' ELSE 'org' END AS visibility \
    FROM source_control_sessions s \
    JOIN factory_project_repositories l ON l.id = s.project_repository_id::uuid \
    JOIN factory_project_source_control_connections c ON c.id = l.connection_id::uuid \
    WHERE s.session_id = $1 AND c.integration_id = ANY($2) AND s.org_id = $3 AND s.user_id = $3 \
    FOR UPDATE OF s";

const RENAME_THREAD: &str = r#"UPDATE mastra_threads SET title = $2,
    metadata = (CASE WHEN jsonb_typeof(metadata::jsonb) = 'object' THEN metadata::jsonb
                    ELSE '{}'::jsonb END) || jsonb_build_object('titlePinned', $3::boolean),
    "updatedAt" = stamp.now, "updatedAtZ" = stamp.now
    FROM (SELECT date_trunc('milliseconds', clock_timestamp()) AS now) stamp
    WHERE id = $1"#;

const RENAME_SESSION: &str = "UPDATE source_control_sessions SET title = $2, \
    updated_at = date_trunc('milliseconds', clock_timestamp()) WHERE session_id = $1";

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
type Pending = AsyncMutex<Option<Reply>>;
static WRITES: LazyLock<Mutex<HashMap<String, Weak<Pending>>>> = LazyLock::new(Mutex::default);

fn writes(id: &str) -> Arc<Pending> {
    let mut writes = WRITES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(lock) = writes.get(id).and_then(Weak::upgrade) {
        return lock;
    }
    writes.retain(|_, entry| entry.strong_count() != 0);
    let lock = Arc::new(AsyncMutex::default());
    writes.insert(id.to_owned(), Arc::downgrade(&lock));
    lock
}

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

async fn target(
    conn: &mut PgConnection,
    id: &str,
    integrations: &[&str],
) -> Result<(String, String), Reply> {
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
    Ok((thread, row.version))
}

async fn generate(
    storage: &ProjectReads,
    runtime: &TurnRuntime,
    thread: &str,
) -> Result<String, Reply> {
    let text = transcript::transcript(&storage.pool, thread)
        .await
        .map_err(storage_error)?
        .ok_or_else(|| {
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "This conversation has no message to name it from yet.",
            )
        })?;
    let observer: Option<String> = sqlx::query_scalar(
        "SELECT observer_model_id FROM memory_settings WHERE org_id=$1 AND user_id=$1",
    )
    .bind(LOCAL)
    .fetch_optional(&storage.pool)
    .await
    .map_err(storage_error)?
    .flatten();
    let observer = observer.as_deref().filter(|s| !s.is_empty());
    let unavailable = || {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "The title model is not configured.",
        )
    };
    let failed = || {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Title generation failed.",
        )
    };
    let personal = observer
        .and_then(|s| s.split_once('/'))
        .and_then(|(provider, model)| {
            let kind = match provider {
                "openai" => WireKind::OpenAi,
                "anthropic" => WireKind::Anthropic,
                _ => return None,
            };
            (!model.is_empty()).then_some((provider, model, kind))
        });
    let title = if let Some((provider, model, kind)) = personal {
        let credentials = super::factory_model_credential_reads::read_credential_snapshot(
            &storage.pool,
            LOCAL,
            LOCAL,
            &storage.sandbox_env_key,
            super::factory_model_projection::CredentialScope::User,
        )
        .await
        .map_err(|_| unavailable())?;
        let key = credentials.get(provider)
            .filter(|secret| secret["type"] == "api_key")
            .and_then(|secret| secret["key"].as_str())
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(||error(StatusCode::INTERNAL_SERVER_ERROR, &format!("No usable {provider} credential is available for {provider}/{model}. This Factory uses personal credentials only, so organization credentials don't apply. Connect the provider, then try again.")))?;
        tokio::time::timeout(
            std::time::Duration::from_secs(60),
            ControllerTitle::generate_personal(kind, model, key, &text),
        )
        .await
        .map_err(|_| failed())?
    } else {
        let (url, key, model) = runtime
            .title_provider()
            .filter(|(_, _, model)| observer.is_none_or(|id| id == *model))
            .ok_or_else(unavailable)?;
        let (url, key, model) = (url.to_owned(), key.to_owned(), model.to_owned());
        tokio::task::spawn_blocking(move || {
            ControllerTitle::new(&url, &key)?.generate(
                &model,
                &text,
                &Arc::new(AtomicBool::new(false)),
            )
        })
        .await
        .map_err(|_| failed())?
    };
    title.map_err(|_| failed())?.ok_or_else(|| {
        error(
            StatusCode::BAD_GATEWAY,
            "The model returned an empty title. Try again.",
        )
    })
}

async fn rename(
    storage: &ProjectReads,
    runtime: &TurnRuntime,
    id: &str,
    manual: Option<String>,
) -> Result<Reply, Reply> {
    let mut tx = storage.pool.begin().await.map_err(storage_error)?;
    let target_before = target(&mut tx, id, storage.integrations).await?;
    let pinned = manual.is_some();
    let raw = if let Some(title) = manual {
        title
    } else {
        tx.commit().await.map_err(storage_error)?;
        let title = generate(storage, runtime, &target_before.0).await?;
        tx = storage.pool.begin().await.map_err(storage_error)?;
        if target(&mut tx, id, storage.integrations).await? != target_before {
            return Err(error(
                StatusCode::CONFLICT,
                "The session changed while generating a title.",
            ));
        }
        title
    };
    let title = normalize_session_title(&raw).ok_or_else(|| {
        error(
            StatusCode::BAD_GATEWAY,
            "The model returned an empty title. Try again.",
        )
    })?;
    if sqlx::query(RENAME_THREAD)
        .bind(&target_before.0)
        .bind(&raw)
        .bind(pinned)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?
        .rows_affected()
        == 0
    {
        return Err(storage_error(sqlx::Error::RowNotFound));
    }

    let mut sidebar = tx.begin().await.map_err(storage_error)?;
    let outcome = sqlx::query(RENAME_SESSION)
        .bind(id)
        .bind(&title)
        .execute(&mut *sidebar)
        .await;
    if outcome.is_ok() {
        sidebar.commit().await.map_err(storage_error)?;
    } else {
        sidebar.rollback().await.map_err(storage_error)?;
    }
    tx.commit().await.map_err(storage_error)?;
    outcome.map_err(storage_error)?;
    Ok((StatusCode::OK, json!({"title":title})))
}

fn read_title(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let body: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).ok()?;
    normalize_session_title(body.get("title")?.as_str()?)
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(runtime): Extension<Arc<TurnRuntime>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let reply = |(status, value)| native_json(status, value, &parts.headers);
    let Ok(Path(id)) = path else {
        return reply(error(StatusCode::NOT_FOUND, "Session not found"));
    };
    let manual = match parts.method {
        Method::POST => None,
        Method::PUT => {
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
            Some(title)
        }
        _ => return super::factory_route_registry::not_found(&parts.headers),
    };
    let writes = writes(&id);
    let mut pending = writes.lock().await;
    if manual.is_none()
        && let Some(previous) = pending.as_ref()
    {
        return reply(previous.clone());
    }
    let generated = manual.is_none();
    let result = rename(&storage, &runtime, &id, manual)
        .await
        .unwrap_or_else(std::convert::identity);
    *pending = generated.then(|| result.clone());
    reply(result)
}
