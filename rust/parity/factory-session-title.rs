//! Manual naming for persisted source-control sessions. Live naming stays with the controller.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use dev::session_runtime::model_resolution::ModelCredentials;
use factory_turn::complete_text::complete_text;
use factory_turn::models_dev::model_base_url;
use factory_turn::ports::CredentialScope;
use factory_turn::provider_resolution::ResolvedCredential;
use factory_turn::rig_boundary::{Speaker, Turn};
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use mastra_pg::memory_settings::get_record;
use serde_json::{Value, json};
use sqlx::{Acquire, PgPool};
use tokio::sync::Mutex as AsyncMutex;

use super::factory_js_text::is_whitespace;
use super::factory_session_title_generate::{
    TITLE_INSTRUCTIONS, TitleMessage, format_messages_for_title, generated_title,
    normalize_session_title,
};
use super::factory_session_title_threads::{Session, newest_namable_thread};
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;
const TITLE_LIMIT: usize = 80;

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

// The PostgreSQL memory store merges object metadata and replaces other JSON types.
// A single UPDATE merges against the locked row, including concurrent metadata edits.
// `$3` is the `titlePinned` flag: a rename pins the title, a generated title does not.
const SET_THREAD_TITLE: &str = r#"UPDATE mastra_threads SET title = $2,
    metadata = (CASE WHEN jsonb_typeof(metadata::jsonb) = 'object' THEN metadata::jsonb
                    ELSE '{}'::jsonb END) || $3::text::jsonb,
    "updatedAt" = stamp.now, "updatedAtZ" = stamp.now
    FROM (SELECT date_trunc('milliseconds', clock_timestamp()) AS now) stamp
    WHERE id = $1"#;
const PINNED: &str = r#"{"titlePinned":true}"#;
const UNPINNED: &str = r#"{"titlePinned":false}"#;

const THREAD_MESSAGES: &str = r#"SELECT role, content::jsonb->>'content' AS content,
    COALESCE(content::jsonb->'parts', '[]'::jsonb)::text AS parts
    FROM mastra_messages WHERE thread_id = $1 ORDER BY "createdAt" DESC, id DESC LIMIT 20"#;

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

enum Generation {
    NotOwned,
    NoConversation,
    HasThread(String),
}

// Read-only gate for the model-backed title: ownership, then the newest namable thread. The
// transaction only exists for the row lock; dropping it rolls back.
async fn generation_gate(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
) -> Result<Generation, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let Some(row) = sqlx::query_as::<_, Ownership>(OWNED_SESSION)
        .bind(session_id)
        .bind(integrations)
        .bind(LOCAL)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Generation::NotOwned);
    };
    Ok(match newest_namable_thread(&mut tx, &session_of(session_id, &row)).await? {
        Some(thread_id) => Generation::HasThread(thread_id),
        None => Generation::NoConversation,
    })
}

/// The outcome of one generation, shared by every request that asked for it while it ran.
type Answer = Result<String, Failure>;

#[derive(Clone)]
enum Failure {
    NoUser,
    EmptyModel,
    Internal(String),
}

const NO_MESSAGE: &str = "This conversation has no message to name it from yet.";
const EMPTY_TITLE: &str = "The model returned an empty title. Try again.";

impl Failure {
    fn response(&self, headers: &HeaderMap) -> Response {
        match self {
            Self::NoUser => native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": NO_MESSAGE}),
                headers,
            ),
            Self::EmptyModel => native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error": EMPTY_TITLE}),
                headers,
            ),
            Self::Internal(message) => native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error", "message": message}),
                headers,
            ),
        }
    }
}

fn internal(error: impl std::fmt::Display) -> Failure {
    Failure::Internal(error.to_string())
}

/// One session's title work runs in order: a generation or rename holds the gate for its whole
/// run. `pending` is the generation in flight, so a second request shares its answer.
#[derive(Default)]
struct Lane {
    gate: AsyncMutex<()>,
    pending: Mutex<Option<(u64, Shared<BoxFuture<'static, Answer>>)>>,
}

static LANES: OnceLock<Mutex<HashMap<String, Arc<Lane>>>> = OnceLock::new();
static NEXT_RUN: AtomicU64 = AtomicU64::new(0);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// A lane nobody holds (no caller, no running generation) is dropped; the map is its only owner.
fn lane_for(session_id: &str) -> Arc<Lane> {
    let mut lanes = locked(LANES.get_or_init(Default::default));
    lanes.retain(|_, lane| Arc::strong_count(lane) > 1);
    lanes
        .entry(session_id.to_owned())
        .or_insert_with(|| Arc::new(Lane::default()))
        .clone()
}

/// The title for `thread_id`, generated once per in-flight run. The run is spawned so it finishes
/// even when the request that started it goes away.
async fn generate(
    pool: PgPool,
    credentials: Arc<ModelCredentials>,
    session_id: String,
    thread_id: String,
) -> Answer {
    let lane = lane_for(&session_id);
    let run = {
        let mut pending = locked(&lane.pending);
        if let Some((_, run)) = pending.as_ref() {
            run.clone()
        } else {
            let seq = NEXT_RUN.fetch_add(1, Ordering::Relaxed);
            let task = tokio::spawn(run_in_lane(
                Arc::clone(&lane),
                seq,
                pool,
                credentials,
                session_id,
                thread_id,
            ));
            let run = async move {
                task.await
                    .unwrap_or_else(|error| Err(internal(error)))
            }
            .boxed()
            .shared();
            *pending = Some((seq, run.clone()));
            run
        }
    };
    run.await
}

async fn run_in_lane(
    lane: Arc<Lane>,
    seq: u64,
    pool: PgPool,
    credentials: Arc<ModelCredentials>,
    session_id: String,
    thread_id: String,
) -> Answer {
    let _turn = lane.gate.lock().await;
    let answer = produce(&pool, &credentials, &session_id, &thread_id).await;
    let mut pending = locked(&lane.pending);
    if matches!(pending.as_ref(), Some((current, _)) if *current == seq) {
        *pending = None;
    }
    answer
}

// source-control-sessions.js title generation: the thread's newest 20 messages, the instructions
// as the system turn, the transcript as the user turn, then the thread and sidebar are renamed.
async fn produce(
    pool: &PgPool,
    credentials: &ModelCredentials,
    session_id: &str,
    thread_id: &str,
) -> Answer {
    let rows = sqlx::query_as::<_, (String, Option<String>, String)>(THREAD_MESSAGES)
        .bind(thread_id)
        .fetch_all(pool)
        .await
        .map_err(internal)?;
    let mut messages = Vec::with_capacity(rows.len());
    for (role, content, parts) in rows.into_iter().rev() {
        let parts: Vec<Value> = serde_json::from_str(&parts).map_err(internal)?;
        messages.push(TitleMessage {
            role,
            content,
            parts,
        });
    }
    if !messages.iter().any(|message| message.role == "user") {
        return Err(Failure::NoUser);
    }
    let transcript = format_messages_for_title(&messages);
    let turns = [
        Turn {
            speaker: Speaker::System,
            parts: &[TITLE_INSTRUCTIONS],
        },
        Turn {
            speaker: Speaker::User,
            parts: &[transcript.as_str()],
        },
    ];

    let record = get_record(pool, LOCAL, LOCAL).await.map_err(internal)?;
    let stored = record
        .as_ref()
        .and_then(|record| record.get("observerModelId"))
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty());
    let model = match stored {
        Some(model) => model.to_owned(),
        None => credentials
            .default_model(LOCAL, LOCAL, CredentialScope::User, None)
            .await
            .map_err(internal)?
            .ok_or_else(|| Failure::Internal("No model is configured for session titles.".to_owned()))?,
    };
    let resolved = credentials
        .resolve(LOCAL, LOCAL, CredentialScope::User, &model)
        .await
        .map_err(internal)?;
    let ResolvedCredential::ApiKey(key) = &resolved.credential else {
        return Err(Failure::Internal(format!(
            "No personal credential answers for {model}."
        )));
    };
    let model_id = model.split_once('/').map_or(model.as_str(), |(_, id)| id);
    let base_url = model_base_url(&resolved.provider, model_id);
    let reply = complete_text(
        &resolved.provider,
        model_id,
        key,
        base_url.as_deref(),
        &turns,
    )
    .await
    .map_err(internal)?;

    let generated = generated_title(&reply);
    let named = normalize_session_title(&generated).ok_or(Failure::EmptyModel)?;
    if sqlx::query(SET_THREAD_TITLE)
        .bind(thread_id)
        .bind(&generated)
        .bind(UNPINNED)
        .execute(pool)
        .await
        .map_err(internal)?
        .rows_affected()
        == 0
    {
        return Err(internal(sqlx::Error::RowNotFound));
    }
    sqlx::query(RENAME_SESSION)
        .bind(session_id)
        .bind(&named)
        .execute(pool)
        .await
        .map_err(internal)?;
    Ok(named)
}

enum Rename {
    Done,
    NotOwned,
    NoConversation,
}

// A rename clears the generation in flight, waits for it to finish, then runs in the lane.
async fn rename_in_lane(
    pool: &PgPool,
    session_id: &str,
    title: &str,
    integrations: &[&str],
) -> Result<Rename, sqlx::Error> {
    let lane = lane_for(session_id);
    let cleared = locked(&lane.pending).take();
    if let Some((_, run)) = cleared {
        let _ = run.await;
    }
    let _turn = lane.gate.lock().await;
    rename(pool, session_id, title, integrations).await
}

async fn rename(
    pool: &PgPool,
    session_id: &str,
    title: &str,
    integrations: &[&str],
) -> Result<Rename, sqlx::Error> {
    // The row lock serializes renames by session without holding a second pool connection.
    let mut tx = pool.begin().await?;
    let Some(row) = sqlx::query_as::<_, Ownership>(OWNED_SESSION)
        .bind(session_id)
        .bind(integrations)
        .bind(LOCAL)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Rename::NotOwned);
    };
    let session = session_of(session_id, &row);
    let Some(thread_id) = newest_namable_thread(&mut tx, &session).await? else {
        return Ok(Rename::NoConversation);
    };
    if sqlx::query(SET_THREAD_TITLE)
        .bind(&thread_id)
        .bind(title)
        .bind(PINNED)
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
    WHERE session_id = $1 AND org_id = $2 AND user_id = $2)";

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
    session_id: &str,
    headers: &HeaderMap,
    message: &str,
) -> Response {
    match sqlx::query_scalar::<_, bool>(OWNED_SESSION_EXISTS)
        .bind(session_id)
        .bind(LOCAL)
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

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(credentials): Extension<Arc<ModelCredentials>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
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
        // missing conversation is 409, and an existing thread is named by the generator.
        let Some(integrations) = storage.cold_session_integrations else {
            return unavailable(&storage.pool, &id, &parts.headers, SESSIONS_UNAVAILABLE).await;
        };
        return match generation_gate(&storage.pool, &id, integrations).await {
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
            Ok(Generation::HasThread(thread_id)) => {
                match generate(storage.pool.clone(), credentials, id, thread_id).await {
                    Ok(title) => native_json(StatusCode::OK, json!({"title": title}), &parts.headers),
                    Err(failure) => failure.response(&parts.headers),
                }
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
        return unavailable(&storage.pool, &id, &parts.headers, RENAME_UNAVAILABLE).await;
    };
    match rename_in_lane(&storage.pool, &id, &title, integrations).await {
        Ok(Rename::Done) => native_json(StatusCode::OK, json!({"title": title}), &parts.headers),
        Ok(Rename::NotOwned) => reply(StatusCode::NOT_FOUND, "Session not found"),
        Ok(Rename::NoConversation) => reply(
            StatusCode::CONFLICT,
            "This session has no conversation to name yet.",
        ),
        Err(error) => internal_error(&error, &parts.headers),
    }
}
