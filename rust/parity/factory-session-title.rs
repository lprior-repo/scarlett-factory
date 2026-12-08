//! Manual naming for persisted source-control sessions. Live naming stays with the controller.

use std::collections::HashMap;
use std::future::Future;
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
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::factory_js_text::is_whitespace;
use super::factory_session_title_generate::{
    TITLE_INSTRUCTIONS, TitleMessage, format_messages_for_title, generated_title,
    normalize_session_title,
};
use super::factory_session_title_threads::{Session, newest_namable_thread};
use super::factory_source_control_sessions::LOCAL_TENANT;
use super::{ProjectReads, native_json};

const BODY_LIMIT: usize = 4_718_592;
const TITLE_LIMIT: usize = 80;

/// The authorized tenant and the integrations its session connections must belong to.
#[derive(Clone, Copy)]
struct Scope {
    integrations: &'static [&'static str],
    org: &'static str,
    user: &'static str,
}

#[derive(sqlx::FromRow)]
struct Ownership {
    org_id: String,
    user_id: String,
    factory_project_id: Option<String>,
    branch: Option<String>,
    origin_session_id: Option<String>,
    visibility: String,
}

// Bound to the authorized tenant: the row must belong to the same org and user. Locked so the
// binding is checked again before any write.
const OWNED_SESSION: &str = "SELECT s.org_id, s.user_id, s.factory_project_id, s.branch, \
    s.origin_session_id, \
    CASE WHEN s.visibility = 'private' THEN 'private' ELSE 'org' END AS visibility \
    FROM source_control_sessions s \
    JOIN factory_project_repositories l ON l.id = s.project_repository_id::uuid \
    JOIN factory_project_source_control_connections c ON c.id = l.connection_id::uuid \
    WHERE s.session_id = $1 AND c.integration_id = ANY($2) AND s.org_id = $3 AND s.user_id = $4 \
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

const OWNED_SESSION_EXISTS: &str = "SELECT EXISTS (SELECT 1 FROM source_control_sessions \
    WHERE session_id = $1 AND org_id = $2 AND user_id = $3)";

fn session_of<'a>(session_id: &'a str, row: &'a Ownership) -> Session<'a> {
    Session {
        id: session_id,
        org: &row.org_id,
        user: &row.user_id,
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
    scope: Scope,
) -> Result<Generation, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let Some(row) = sqlx::query_as::<_, Ownership>(OWNED_SESSION)
        .bind(session_id)
        .bind(scope.integrations)
        .bind(scope.org)
        .bind(scope.user)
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

/// What a queued generation resolved to, shared by every request that asked for it while it was
/// queued. Ownership and the thread lookup happen inside the generation's lane slot.
#[derive(Clone)]
enum Generated {
    NotOwned,
    NoConversation,
    Title(String),
}
type Answer = Result<Generated, Failure>;
type Run = Shared<BoxFuture<'static, Answer>>;
type Done = Shared<BoxFuture<'static, ()>>;

#[derive(Clone)]
enum Failure {
    NoUser,
    EmptyModel,
    // The session was renamed away from the caller, or its newest thread changed after the
    // model answered; nothing is written.
    NotOwned,
    ThreadChanged,
    Internal(String),
}

const NO_MESSAGE: &str = "This conversation has no message to name it from yet.";
const EMPTY_TITLE: &str = "The model returned an empty title. Try again.";
const NOT_FOUND: &str = "Session not found";
const NO_CONVERSATION: &str = "This session has no conversation to name yet.";

impl Failure {
    // source-control-sessions.js:760-761: a generation error answers 500 with its message alone.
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
            Self::NotOwned => native_json(StatusCode::NOT_FOUND, json!({"error": NOT_FOUND}), headers),
            Self::ThreadChanged => {
                native_json(StatusCode::CONFLICT, json!({"error": NO_CONVERSATION}), headers)
            }
            Self::Internal(message) => {
                native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": message}), headers)
            }
        }
    }
}

fn internal(error: impl std::fmt::Display) -> Failure {
    Failure::Internal(error.to_string())
}

/// Per-session FIFO. `tail` is the done signal of the last operation reserved; each new operation
/// waits on it. `generating` is the queued or running generation that later POSTs may share, until
/// a rename is reserved behind it.
#[derive(Default)]
struct Lane {
    last: u64,
    tail: Option<Done>,
    generating: Option<(u64, Run)>,
}

type Registry = HashMap<String, Lane>;
static LANES: OnceLock<Mutex<Registry>> = OnceLock::new();

fn registry() -> MutexGuard<'static, Registry> {
    LANES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

struct Slot {
    seq: u64,
    prev: Option<Done>,
    // Dropping this (normally or while unwinding) completes the slot and wakes the next one.
    finished: oneshot::Sender<()>,
}

// Takes the next place in the session's FIFO. Called under the registry lock before any await, so
// call order is execution order: a PUT reserved between two POSTs runs between their generations.
fn reserve(registry: &mut Registry, session_id: &str) -> Slot {
    let lane = registry.entry(session_id.to_owned()).or_default();
    lane.last += 1;
    let (finished, signal) = oneshot::channel::<()>();
    let done: Done = async move {
        let _ = signal.await;
    }
    .boxed()
    .shared();
    Slot {
        seq: lane.last,
        prev: lane.tail.replace(done),
        finished,
    }
}

// Runs on every exit of a slot, including a panic. It drops the session's registry entry only
// when nothing was reserved after this slot, so the registry never grows with idle sessions.
struct Retire {
    session: String,
    seq: u64,
}

impl Drop for Retire {
    fn drop(&mut self) {
        let mut registry = registry();
        let Some(lane) = registry.get_mut(&self.session) else {
            return;
        };
        if matches!(&lane.generating, Some((seq, _)) if *seq == self.seq) {
            lane.generating = None;
        }
        if lane.last == self.seq {
            registry.remove(&self.session);
        }
    }
}

async fn run_slot<T>(session: String, slot: Slot, work: impl Future<Output = T>) -> T {
    let Slot {
        seq,
        prev,
        finished,
    } = slot;
    let retire = Retire { session, seq };
    if let Some(prev) = prev {
        prev.await;
    }
    let out = work.await;
    drop(retire);
    drop(finished);
    out
}

// Takes the next place in `session`'s FIFO and runs `work` there once every earlier place has
// finished. The reservation is made under the caller's registry lock, so the caller decides the
// order; the work itself runs in a supervised task.
fn spawn_in_lane<T: Send + 'static>(
    registry: &mut Registry,
    session: String,
    work: impl Future<Output = T> + Send + 'static,
) -> (u64, JoinHandle<T>) {
    let slot = reserve(registry, &session);
    let seq = slot.seq;
    (seq, tokio::spawn(run_slot(session, slot, work)))
}

// Reserves the generation's place in the session's FIFO before returning, so a PUT reserved after
// this POST runs after it. The ownership and thread checks run inside that place, so they see
// every rename queued before this generation. A request that arrives while a generation is still
// queued or running shares it; one that arrives after a rename regenerates.
fn enqueue_generation(
    pool: PgPool,
    credentials: Arc<ModelCredentials>,
    session_id: String,
    scope: Scope,
) -> Run {
    let mut registry = registry();
    if let Some((_, run)) = registry.get(&session_id).and_then(|lane| lane.generating.as_ref()) {
        return run.clone();
    }
    let work_key = session_id.clone();
    let (seq, task) = spawn_in_lane(&mut registry, session_id.clone(), async move {
        generate(&pool, &credentials, &work_key, scope).await
    });
    let run: Run = async move { task.await.unwrap_or_else(|error| Err(internal(error))) }
        .boxed()
        .shared();
    if let Some(lane) = registry.get_mut(&session_id) {
        lane.generating = Some((seq, run.clone()));
    }
    run
}

async fn generate(
    pool: &PgPool,
    credentials: &ModelCredentials,
    session_id: &str,
    scope: Scope,
) -> Answer {
    match generation_gate(pool, session_id, scope).await.map_err(internal)? {
        Generation::NotOwned => Ok(Generated::NotOwned),
        Generation::NoConversation => Ok(Generated::NoConversation),
        Generation::HasThread(thread_id) => produce(pool, credentials, session_id, &thread_id, scope).await,
    }
}

// source-control-sessions.js title generation: the thread's newest 20 messages, the instructions
// as the system turn, the transcript as the user turn, then the thread and sidebar are renamed.
async fn produce(
    pool: &PgPool,
    credentials: &ModelCredentials,
    session_id: &str,
    thread_id: &str,
    scope: Scope,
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

    let record = get_record(pool, scope.org, scope.user).await.map_err(internal)?;
    let stored = record
        .as_ref()
        .and_then(|record| record.get("observerModelId"))
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty());
    let model = match stored {
        Some(model) => model.to_owned(),
        None => credentials
            .default_model(scope.org, scope.user, CredentialScope::User, None)
            .await
            .map_err(internal)?
            .ok_or_else(|| {
                Failure::Internal("No model is configured for session titles.".to_owned())
            })?,
    };
    let resolved = credentials
        .resolve(scope.org, scope.user, CredentialScope::User, &model)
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

    // The write rechecks the binding under the session's row lock: a session the caller no longer
    // owns, or one whose newest thread moved while the model answered, is left untouched.
    let mut tx = pool.begin().await.map_err(internal)?;
    let Some(row) = sqlx::query_as::<_, Ownership>(OWNED_SESSION)
        .bind(session_id)
        .bind(scope.integrations)
        .bind(scope.org)
        .bind(scope.user)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?
    else {
        return Err(Failure::NotOwned);
    };
    match newest_namable_thread(&mut tx, &session_of(session_id, &row))
        .await
        .map_err(internal)?
    {
        Some(current) if current == thread_id => {}
        _ => return Err(Failure::ThreadChanged),
    }
    if sqlx::query(SET_THREAD_TITLE)
        .bind(thread_id)
        .bind(&generated)
        .bind(UNPINNED)
        .execute(&mut *tx)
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
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    Ok(Generated::Title(named))
}

enum Rename {
    Done,
    NotOwned,
    NoConversation,
}

/// Reserves a PUT behind every reserved generation for the session. It also clears the generation
/// that later POSTs could share, so a POST after this PUT regenerates.
fn enqueue_rename(
    pool: PgPool,
    session_id: String,
    title: String,
    scope: Scope,
) -> BoxFuture<'static, Result<Rename, sqlx::Error>> {
    let task = {
        let mut registry = registry();
        if let Some(lane) = registry.get_mut(&session_id) {
            lane.generating = None;
        }
        spawn_in_lane(&mut registry, session_id.clone(), async move {
            rename(&pool, &session_id, &title, scope).await
        })
        .1
    };
    async move {
        match task.await {
            Ok(outcome) => outcome,
            Err(error) => Err(sqlx::Error::Io(std::io::Error::other(error))),
        }
    }
    .boxed()
}

async fn rename(
    pool: &PgPool,
    session_id: &str,
    title: &str,
    scope: Scope,
) -> Result<Rename, sqlx::Error> {
    // The row lock serializes renames by session without holding a second pool connection.
    let mut tx = pool.begin().await?;
    let Some(row) = sqlx::query_as::<_, Ownership>(OWNED_SESSION)
        .bind(session_id)
        .bind(scope.integrations)
        .bind(scope.org)
        .bind(scope.user)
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
    scope: Scope,
) -> Response {
    match sqlx::query_scalar::<_, bool>(OWNED_SESSION_EXISTS)
        .bind(session_id)
        .bind(scope.org)
        .bind(scope.user)
        .fetch_one(pool)
        .await
    {
        Ok(true) => native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": message}),
            headers,
        ),
        Ok(false) => native_json(StatusCode::NOT_FOUND, json!({"error": NOT_FOUND}), headers),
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
            json!({"error": NOT_FOUND}),
            request.headers(),
        );
    };
    let (parts, body) = request.into_parts();
    let tenant = LOCAL_TENANT;
    let scope = Scope {
        integrations: storage.cold_session_integrations.unwrap_or(&[]),
        org: tenant.org,
        user: tenant.user,
    };
    if parts.method == Method::POST {
        // source-control-sessions.js:730-761: an owned session without a controller is 503, a
        // missing conversation is 409, and an existing thread is named by the generator.
        let Some(integrations) = storage.cold_session_integrations else {
            return unavailable(&storage.pool, &id, &parts.headers, SESSIONS_UNAVAILABLE, scope)
                .await;
        };
        let scope = Scope {
            integrations,
            ..scope
        };
        // source-control-sessions.js:730-748: ownership (404) and the newest thread (409) are
        // answered for this request before it asks for a title, so a request is never answered
        // from a shared generation it would not have been allowed to start.
        match generation_gate(&storage.pool, &id, scope).await {
            Ok(Generation::NotOwned) => {
                return native_json(StatusCode::NOT_FOUND, json!({"error": NOT_FOUND}), &parts.headers);
            }
            Ok(Generation::NoConversation) => {
                return native_json(StatusCode::CONFLICT, json!({"error": NO_CONVERSATION}), &parts.headers);
            }
            Ok(Generation::HasThread(_)) => {}
            Err(error) => return internal(error).response(&parts.headers),
        }
        let run = enqueue_generation(storage.pool.clone(), credentials, id, scope);
        return match run.await {
            Ok(Generated::Title(title)) => {
                native_json(StatusCode::OK, json!({"title": title}), &parts.headers)
            }
            Ok(Generated::NotOwned) => {
                native_json(StatusCode::NOT_FOUND, json!({"error": NOT_FOUND}), &parts.headers)
            }
            Ok(Generated::NoConversation) => {
                native_json(StatusCode::CONFLICT, json!({"error": NO_CONVERSATION}), &parts.headers)
            }
            Err(failure) => failure.response(&parts.headers),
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
        return unavailable(&storage.pool, &id, &parts.headers, RENAME_UNAVAILABLE, scope).await;
    };
    let scope = Scope {
        integrations,
        ..scope
    };
    match enqueue_rename(storage.pool.clone(), id, title.clone(), scope).await {
        Ok(Rename::Done) => native_json(StatusCode::OK, json!({"title": title}), &parts.headers),
        Ok(Rename::NotOwned) => reply(StatusCode::NOT_FOUND, NOT_FOUND),
        Ok(Rename::NoConversation) => reply(StatusCode::CONFLICT, NO_CONVERSATION),
        Err(error) => internal_error(&error, &parts.headers),
    }
}

#[cfg(test)]
mod lane_tests {
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;

    use tokio::sync::oneshot;

    use super::{registry, spawn_in_lane};

    type Log = Arc<Mutex<Vec<&'static str>>>;

    fn push(log: &Log, entry: &'static str) {
        log.lock().unwrap_or_else(PoisonError::into_inner).push(entry);
    }

    fn entries(log: &Log) -> Vec<&'static str> {
        log.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    #[tokio::test]
    async fn operations_run_in_reservation_order_behind_a_blocked_reply() {
        let session = "lane-test-order".to_owned();
        let log: Log = Arc::default();
        let (release, gate) = oneshot::channel::<()>();

        let mut reserved = {
            let mut registry = registry();
            let first = {
                let log = log.clone();
                async move {
                    push(&log, "generate-1 start");
                    let _ = gate.await;
                    push(&log, "generate-1 end");
                }
            };
            let (_, generate_1) = spawn_in_lane(&mut registry, session.clone(), first);
            let rename = {
                let log = log.clone();
                async move {
                    push(&log, "rename start");
                    push(&log, "rename end");
                }
            };
            let (_, rename_task) = spawn_in_lane(&mut registry, session.clone(), rename);
            let generate_2 = {
                let log = log.clone();
                async move {
                    push(&log, "generate-2 start");
                    push(&log, "generate-2 end");
                }
            };
            let (_, generate_2_task) = spawn_in_lane(&mut registry, session.clone(), generate_2);
            vec![generate_1, rename_task, generate_2_task]
        };

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(entries(&log), ["generate-1 start"]);

        let _ = release.send(());
        for task in reserved.drain(..) {
            assert!(task.await.is_ok());
        }
        assert_eq!(
            entries(&log),
            [
                "generate-1 start",
                "generate-1 end",
                "rename start",
                "rename end",
                "generate-2 start",
                "generate-2 end",
            ]
        );
    }

    #[tokio::test]
    async fn a_drained_session_leaves_no_registry_entry() {
        let session = "lane-test-prune".to_owned();
        let (_, task) = spawn_in_lane(&mut registry(), session.clone(), async {});
        assert!(task.await.is_ok());
        assert!(!registry().contains_key(&session));
    }

    #[tokio::test]
    async fn a_panicking_operation_does_not_stall_the_next_one() {
        let session = "lane-test-panic".to_owned();
        let (first, second) = {
            let mut registry = registry();
            let (_, first) =
                spawn_in_lane::<()>(&mut registry, session.clone(), async { panic!("exploded") });
            let (_, second) = spawn_in_lane::<u8>(&mut registry, session.clone(), async { 7 });
            (first, second)
        };
        assert!(matches!(first.await, Err(error) if error.is_panic()));
        assert!(matches!(second.await, Ok(7)));
        assert!(!registry().contains_key(&session));
    }
}
