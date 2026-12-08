//! Native AgentController no-session contract.
//!
//! Scarlett fixes the controller id to `code` (`@mastra/factory/dist/factory.js:164`)
//! and configures `modes: false`; Code SDK turns that into its single Build mode
//! (`@mastra/code-sdk/dist/index.js:943`, `agents/modes/build.js:3-4`).
//! The list handler serializes these configured modes
//! (`agent-controller-iTmSe1qY.js:1290-1316`).
//!
//! Native-only Scarlett has no live Mastra session of its own. This module reproduces
//! controller initialization reads, empty thread listings, request validation,
//! and the original not-started/not-found error branches. Successful operations
//! against an existing live session remain on Mastra: session recovery maps
//! SESSION_NOT_STARTED to 404 in `agent-controller-iTmSe1qY.js:211-233`, with
//! callers at `600-767,916-1206,1394-1614,1698-1978`. The special code transcript
//! endpoint remains the separate native route in `factory-router.rs`.

use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    body::{Body, to_bytes},
    extract::{Extension, Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use dev::session_runtime::{DisplayState, SessionError, SessionRegistry, SessionSpec};
use serde_json::{Map, Value, json};

use mastra_contracts::v8_json_diagnostic::json_parse_error;
use mastra_pg::mastra_memory::thread_exists;
use mastra_pg::memory_thread_list::{
    SortDirection, ThreadFilter, ThreadListArgs, ThreadOrder, ThreadOrderField, list_threads,
};
use mastra_pg::thread_session_store::load_thread;
use mastra_pg::thread_state::{ThreadStateError, ThreadStateStore};
use mastra_pg::workflow_summary_list::PerPage;
use ring::error::Unspecified;
use ring::rand::{SecureRandom, SystemRandom};
use sqlx::PgPool;

use super::factory_mastra_api_agent_controller_send::{
    TurnPrincipal, dispatch_message, register_created_response, session_model_id,
};
use super::factory_request_auth::resolve_request_auth;
use factory_live_sessions::live_runs::LiveRunRegistry;
use mastra_harness::messages::UserTurn;
use std::sync::Arc;
use dev::session_runtime::model_resolution::ModelCredentials;
use factory_turn::ports::CredentialScope;

use super::{
    Original, ProjectReads, factory_session_reads, local_mutation_request, native_json, original,
    plain_loopback_request,
};

const BODY_LIMIT: usize = 1_048_576;

#[derive(Clone, Copy)]
enum BodyContract {
    SessionCreate,
    Required(&'static [&'static str]),
    Object,
}

fn body_contract(method: &Method, path: &str) -> Option<BodyContract> {
    match (method, path) {
        (&Method::POST, p) if p.ends_with("/sessions") => Some(BodyContract::SessionCreate),
        (&Method::POST, p)
            if p.ends_with("/messages") || p.ends_with("/steer") || p.ends_with("/follow-up") =>
        {
            Some(BodyContract::Required(&["message"]))
        }
        (&Method::POST, p) if p.ends_with("/tool-approval") => {
            Some(BodyContract::Required(&["toolCallId", "approved"]))
        }
        (&Method::POST, p) if p.ends_with("/tool-suspension") => {
            Some(BodyContract::Required(&["toolCallId", "resumeData"]))
        }
        (&Method::POST, p) if p.ends_with("/mode") => Some(BodyContract::Required(&["modeId"])),
        (&Method::POST, p) if p.ends_with("/model") => Some(BodyContract::Required(&["modelId"])),
        (&Method::POST, p) if p.ends_with("/thread") => Some(BodyContract::Required(&["threadId"])),
        (&Method::POST, p) if p.ends_with("/notifications") => {
            Some(BodyContract::Required(&["source", "kind", "summary"]))
        }
        (&Method::POST, p) if p.ends_with("/resource") => {
            Some(BodyContract::Required(&["newResourceId"]))
        }
        // The original looks the session up before it validates a PUT body, so a missing
        // session (every native session today) answers 404. Re-add `BodyContract::Object`
        // here once the native registry can hold a session.
        (&Method::PUT, p) if p.ends_with("/permissions/category") => {
            Some(BodyContract::Required(&["category", "policy"]))
        }
        (&Method::PUT, p) if p.ends_with("/permissions/tool") => {
            Some(BodyContract::Required(&["toolName", "policy"]))
        }
        (&Method::PUT, p) if p.ends_with("/state") => Some(BodyContract::Required(&["state"])),
        (&Method::POST, p) if p.ends_with("/threads/clone") => Some(BodyContract::Object),
        (&Method::POST, p) if p.ends_with("/threads") => Some(BodyContract::Object),
        (&Method::PUT, p) if p.contains("/threads/") => Some(BodyContract::Required(&["title"])),
        _ => None,
    }
}

fn validation_failure(contract: BodyContract, body: Option<&Value>) -> Option<Value> {
    let issue = |field: &str, message: String| invalid_body(field, message);
    let Some(Value::Object(object)) = body else {
        return Some(issue(
            "root",
            "Invalid input: expected object, received undefined".to_owned(),
        ));
    };
    match contract {
        BodyContract::SessionCreate if object.contains_key("sessionScope") => Some(issue(
            "sessionScope",
            "sessionScope was removed; address the session by sessionId".to_owned(),
        )),
        BodyContract::SessionCreate
            if !object.contains_key("resourceId") && !object.contains_key("sessionId") =>
        {
            Some(issue(
                "root",
                "resourceId or sessionId is required".to_owned(),
            ))
        }
        BodyContract::Required(fields) => fields.iter().find_map(|field| {
            let valid = object.get(*field).is_some_and(|value| match *field {
                "approved" => value.is_boolean(),
                "resumeData" | "state" => true,
                _ => value.is_string(),
            });
            (!valid).then(|| {
                let received = object
                    .get(*field)
                    .map_or("undefined", |value| json_kind(value));
                issue(
                    field,
                    format!(
                        "Invalid input: expected {}, received {received}",
                        expected_kind(field)
                    ),
                )
            })
        }),
        BodyContract::SessionCreate | BodyContract::Object => None,
    }
}

/// Reports a non-empty body that `JSON.parse` rejects, as Factory's body parser does.
fn malformed_body(bytes: &[u8]) -> Option<Value> {
    json_parse_error(&String::from_utf8_lossy(bytes)).map(|message| {
        json!({"error":"Invalid request body","issues":[{"field":"body","message":message}]})
    })
}

fn random_uuid(random: &dyn SecureRandom) -> Result<String, Unspecified> {
    let mut bytes = [0_u8; 16];
    random.fill(&mut bytes)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

/// Registers the session a successful controller create answered with (`sessionId`, `resourceId`,
/// `threadId`), owned by `owner_id` within `org_id`, in the one live registry that reads and
/// sends share.
fn register_created_response(
    sessions: &SessionRegistry,
    owner_id: &str,
    org_id: &str,
    response: &Value,
    resource_explicit: bool,
) -> Result<(), SessionError> {
    let text = |key: &str| {
        response
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let thread_id = Some(text("threadId")).filter(|thread| !thread.is_empty());
    sessions
        .create_session(SessionSpec {
            id: text("sessionId").to_owned(),
            owner_id: owner_id.to_owned(),
            resource_id: text("resourceId").to_owned(),
            resource_explicit,
            org_id: Some(org_id.to_owned()).filter(|org| !org.is_empty()),
            thread_id: thread_id.map(str::to_owned),
            project_id: None,
            initial_state: Map::new(),
            repo: None,
            saved_usage: None,
        })
        .map(|_| ())
}

/// Builds the response Mastra gives for a session created without addressing ids.
fn create_session_response(random: &dyn SecureRandom) -> Result<Value, Unspecified> {
    Ok(json!({
        "controllerId":"code",
        "sessionId":"",
        "resourceId":"",
        "threadId":random_uuid(random)?,
    }))
}

/// The body-addressed create's native answer, or `None` when Mastra must answer. The session
/// target is the session id, else the resource id; the resource target is the resource id.
/// Mastra's create honors an addressed thread id, so that create stays with Mastra.
async fn addressed_create(
    storage: &ProjectReads,
    original: &Original,
    session_id: Option<&str>,
    resource_id: Option<&str>,
    thread_id: Option<&str>,
) -> Option<(StatusCode, Value)> {
    let integrations = storage
        .cold_session_integrations
        .or_else(|| matches!(original, Original::Disabled).then_some(storage.integrations))?;
    match factory_session_reads::create_reachable(
        &storage.pool,
        session_id.or(resource_id),
        resource_id,
        integrations,
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            return Some((StatusCode::NOT_FOUND, json!({"error":"Session not found"})));
        }
        Err(error) => {
            eprintln!("Native controller create fallback: {error}");
            return None;
        }
    }
    if resource_id.is_none()
        && let Some(session_id) = session_id
    {
        match factory_session_reads::create_ownership_unavailable(
            &storage.pool,
            session_id,
            integrations,
        )
        .await
        {
            Ok(true) => {
                if let Err(error) = resource_thread(&storage.pool, session_id, None).await {
                    eprintln!("Native controller thread create failed: {error}");
                }
                return Some((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Factory session ownership is unavailable."}),
                ));
            }
            Ok(false) => {}
            Err(error) => {
                eprintln!("Native controller create fallback: {error}");
                return None;
            }
        }
    }
    let target = session_id.or(resource_id)?;
    if let Some(thread_id) = thread_id {
        return Some(
            match create_addressed_thread(
                &storage.pool,
                target,
                resource_id,
                thread_id,
                session_id.is_none(),
            )
            .await
            {
                Ok(response) => response,
                Err(error) => {
                    eprintln!("Native controller thread create failed: {error}");
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"error creating controller session"}),
                    )
                }
            },
        );
    }
    Some(
        match resource_thread(&storage.pool, target, resource_id).await {
            Ok(response) => response,
            Err(error) => {
                eprintln!("Native controller thread create failed: {error}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"error creating controller session"}),
                )
            }
        },
    )
}

/// Mastra's `createSession` with a `threadId` (agent-controller-uT4kW9LT.js:7761-7773): a thread
/// of another resource fails the create, the session's resource switches to a thread it owns, and
/// a missing thread is created with the initial metadata of `#create` (2337-2395).
async fn create_addressed_thread(
    pool: &PgPool,
    target: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    stamp_session: bool,
) -> Result<(StatusCode, Value), sqlx::Error> {
    let resource = match resource_id {
        Some(resource) => resource.to_owned(),
        None => thread_resource(pool, target)
            .await?
            .unwrap_or_else(|| target.to_owned()),
    };
    let stored = match thread_resource(pool, thread_id).await? {
        Some(stored) => stored,
        None => {
            let Some(mut metadata) = initial_thread_metadata() else {
                return Ok((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"error creating controller session"}),
                ));
            };
            if stamp_session {
                metadata["factorySessionId"] = json!(target);
            }
            insert_thread(pool, thread_id, &resource, metadata).await?;
            thread_resource(pool, thread_id).await?.unwrap_or_default()
        }
    };
    if stored != resource {
        return Ok((
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": format!("Thread not found: {thread_id}")}),
        ));
    }
    Ok((
        StatusCode::OK,
        json!({
            "controllerId":"code",
            "sessionId":target,
            "resourceId":resource,
            "threadId":thread_id,
        }),
    ))
}

/// Mastra's `createSession` without a `threadId` (agent-controller-uT4kW9LT.js:7894-7917): the
/// session resumes on the resource's most recently updated thread; a resource with none gets a new
/// thread with the initial metadata of `#create`.
async fn resource_thread(
    pool: &PgPool,
    target: &str,
    resource_id: Option<&str>,
) -> Result<(StatusCode, Value), sqlx::Error> {
    let resource = match resource_id {
        Some(resource) => resource.to_owned(),
        None => thread_resource(pool, target)
            .await?
            .unwrap_or_else(|| target.to_owned()),
    };
    let recent: Option<String> = sqlx::query_scalar(
        r#"SELECT id FROM mastra_threads WHERE "resourceId" = $1
           ORDER BY "updatedAtZ" DESC LIMIT 1"#,
    )
    .bind(&resource)
    .fetch_optional(pool)
    .await?;
    let thread_id = match recent {
        Some(thread_id) => thread_id,
        None => {
            let (Some(metadata), Ok(thread_id)) =
                (initial_thread_metadata(), random_uuid(&SystemRandom::new()))
            else {
                return Ok((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"error creating controller session"}),
                ));
            };
            insert_thread(pool, &thread_id, &resource, metadata).await?;
            thread_id
        }
    };
    Ok((
        StatusCode::OK,
        json!({
            "controllerId":"code",
            "sessionId":target,
            "resourceId":resource,
            "threadId":thread_id,
        }),
    ))
}

/// Inserts a thread row with the `#create` metadata; an existing id is left untouched.
async fn insert_thread(
    pool: &PgPool,
    thread_id: &str,
    resource: &str,
    metadata: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","createdAtZ","updatedAt","updatedAtZ")
           VALUES ($1,$2,'',$3,NOW(),NOW(),NOW(),NOW()) ON CONFLICT (id) DO NOTHING"#,
    )
    .bind(thread_id)
    .bind(resource)
    .bind(metadata)
    .execute(pool)
    .await?;
    Ok(())
}

async fn thread_resource(pool: &PgPool, thread_id: &str) -> Result<Option<String>, sqlx::Error> {
    Ok(load_thread(pool, thread_id)
        .await?
        .and_then(|thread| thread.resource_id))
}

/// `#create`'s metadata for a session's first thread (2337-2395): startup mode, the model under
/// persistence version 2, and the owner. The model is the builtin openai build mode's default.
fn initial_thread_metadata() -> Option<Value> {
    let (_, pack) = mastra_settings::packs::get_builtin_mode_pack("openai")?;
    let model = pack.models.get("build")?.as_str()?;
    Some(json!({
        "currentModeId":"build",
        "currentModelId":model,
        "modelPersistenceVersion":2,
        "ownerId":"mastra-code",
        "createdBy":"mastra-code",
    }))
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn expected_kind(field: &str) -> &'static str {
    match field {
        "approved" => "boolean",
        "resumeData" | "state" => "object",
        _ => "string",
    }
}

fn static_body(path: &str) -> Option<Value> {
    match path {
        "/api/agent-controller" => Some(json!({"agentControllers":[{"id":"code"}]})),
        "/api/agent-controller/code/modes" => {
            Some(json!({"modes":[{"id":"build","name":"Build"}]}))
        }
        "/api/agent-controller/code/active-runs" => Some(json!({"runs":[]})),
        "/api/agent-controller/code/models" => Some(json!({"models":[]})),
        "/api/agent-controller/code/workspace" => Some(json!({"hasWorkspace":true,"isReady":true})),
        _ => None,
    }
}

fn controller_not_found(controller_id: &str) -> Value {
    json!({"error":format!("agent controller \"{controller_id}\" not found")})
}

fn session_not_started(session_id: &str) -> Value {
    json!({"error":format!(
        "No session \"{session_id}\" has been started. Create it with POST /agent-controller/:controllerId/sessions first."
    )})
}

/// Mastra's session state keys (`#create` metadata and the session model store), not thread tags.
const SESSION_STATE_KEYS: [&str; 15] = [
    "currentModelId",
    "modelPersistenceVersion",
    "currentModeId",
    "observerModelId",
    "reflectorModelId",
    "observerModelSelection",
    "reflectorModelSelection",
    "observationThreshold",
    "reflectionThreshold",
    "tokenUsage",
    "ownerId",
    "createdBy",
    "thinkingLevel",
    "notifications",
    "permissionRules",
];
const MODE_MODEL_PREFIX: &str = "modeModelId_";

fn is_tag_key(key: &str) -> bool {
    !SESSION_STATE_KEYS.contains(&key) && !key.starts_with(MODE_MODEL_PREFIX)
}

/// The string-valued tags on a thread's metadata.
fn thread_tags(metadata: Option<&Value>) -> Map<String, Value> {
    metadata
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(key, value)| is_tag_key(key) && value.is_string())
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// The thread a session resolves to, as Mastra's `getExistingSession`: a live session in the
/// shared registry, else recovery from storage (the resource of the thread named by the session
/// id, else the session id, and that resource's most recently updated thread). `None` is Mastra's
/// `SESSION_NOT_STARTED`. Read-only: nothing is created.
async fn resolve_session_thread(
    pool: &PgPool,
    sessions: &SessionRegistry,
    session_id: &str,
) -> Result<Option<String>, sqlx::Error> {
    if let Some(thread) = sessions
        .get_session(session_id)
        .and_then(|live| live.current_thread())
    {
        return Ok(Some(thread));
    }
    let resource = thread_resource(pool, session_id)
        .await?
        .unwrap_or_else(|| session_id.to_owned());
    sqlx::query_scalar(
        r#"SELECT id FROM mastra_threads WHERE "resourceId" = $1
           ORDER BY "updatedAtZ" DESC LIMIT 1"#,
    )
    .bind(resource)
    .fetch_optional(pool)
    .await
}

const THINKING_LEVELS: [&str; 6] = ["off", "low", "medium", "high", "xhigh", "max"];
const NOTIFICATION_MODES: [&str; 4] = ["off", "bell", "system", "both"];

/// The stored thread's `metadata` object: the session state of a session that is not live, as
/// Mastra resumes it from storage.
async fn thread_metadata(pool: &PgPool, thread_id: &str) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar::<_, Option<Value>>("SELECT metadata FROM mastra_threads WHERE id = $1")
        .bind(thread_id)
        .fetch_optional(pool)
        .await
        .map(Option::flatten)
}

/// One stored task, projected to the fields `taskSnapshotSchema` keeps; `None` when any is
/// missing or ill-typed.
fn task_snapshot(item: &Value) -> Option<Value> {
    let object = item.as_object()?;
    let field = |name: &str| object.get(name).and_then(Value::as_str);
    let status = field("status")?;
    if !matches!(status, "pending" | "in_progress" | "completed") {
        return None;
    }
    let (id, content, active_form) = (field("id")?, field("content")?, field("activeForm")?);
    Some(json!({"id": id, "content": content, "status": status, "activeForm": active_form}))
}

/// The durable task list. Mastra parses the whole stored list and answers `[]` when any item
/// fails, so a partly valid list is never shown.
fn session_tasks(stored: Option<Value>) -> Value {
    let Some(Value::Array(items)) = stored else {
        return json!([]);
    };
    items
        .iter()
        .map(task_snapshot)
        .collect::<Option<Vec<_>>>()
        .map_or_else(|| json!([]), Value::Array)
}

fn session_state_failure(error: &impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("Native session state failed: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error reading controller session state"}),
        headers,
    )
}

/// `GET .../sessions/:id`: the session's mode, model, thread, durable tasks, display state and
/// settings, as Mastra's `getAgentControllerSessionState` projects them. A live session answers
/// from its own state, turn and reducer; a stored one from its thread's metadata, with no turn
/// running and a fresh reducer.
async fn session_state_response(
    pool: &PgPool,
    sessions: &SessionRegistry,
    controller_id: &str,
    session_id: &str,
    own_thread: Option<String>,
    requested_thread: Option<&str>,
    headers: &HeaderMap,
) -> Response {
    let live = sessions.get_session(session_id);
    let resource_id = match (&live, &own_thread) {
        (Some(live), _) => live.resource_id().to_owned(),
        (None, Some(thread)) => match thread_resource(pool, thread).await {
            Ok(resource) => resource.unwrap_or_else(|| session_id.to_owned()),
            Err(error) => return session_state_failure(&error, headers),
        },
        (None, None) => session_id.to_owned(),
    };
    if let Some(requested) = requested_thread {
        match thread_exists(pool, requested, &resource_id).await {
            Ok(true) => {}
            Ok(false) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error": format!("thread \"{requested}\" not found")}),
                    headers,
                );
            }
            Err(error) => return session_state_failure(&error, headers),
        }
    }
    let thread_id = requested_thread
        .map(str::to_owned)
        .or_else(|| own_thread.clone());
    let (state, display, running) = match &live {
        Some(live) => (
            live.state().get(),
            live.display_state(),
            live.turn_running(),
        ),
        _ => {
            let metadata = match &thread_id {
                Some(thread) => match thread_metadata(pool, thread).await {
                    Ok(metadata) => metadata,
                    Err(error) => return session_state_failure(&error, headers),
                },
                None => None,
            };
            let display =
                DisplayState::restored(metadata.as_ref().and_then(|m| m.get("tokenUsage")));
            let state = match &live {
                Some(live) => live.state().get(),
                None => metadata
                    .and_then(|m| m.as_object().cloned())
                    .unwrap_or_default(),
            };
            (state, display, false)
        }
    };
    let stored_tasks = match &thread_id {
        Some(thread) => match ThreadStateStore::new(pool.clone(), "public") {
            Ok(store) => match store.get_state(thread, "task").await {
                Ok(tasks) => tasks,
                Err(error) => return session_state_failure(&error, headers),
            },
            Err(error) => return session_state_failure(&error, headers),
        },
        None => None,
    };
    let mut settings = Map::new();
    settings.insert(
        "yolo".to_owned(),
        json!(state.get("yolo") == Some(&Value::Bool(true))),
    );
    if let Some(level) = state
        .get("thinkingLevel")
        .and_then(Value::as_str)
        .filter(|level| THINKING_LEVELS.contains(level))
    {
        settings.insert("thinkingLevel".to_owned(), json!(level));
    }
    let notifications = state
        .get("notifications")
        .and_then(Value::as_str)
        .filter(|mode| NOTIFICATION_MODES.contains(mode))
        .unwrap_or("off");
    settings.insert("notifications".to_owned(), json!(notifications));
    settings.insert(
        "smartEditing".to_owned(),
        json!(state.get("smartEditing") != Some(&Value::Bool(false))),
    );
    native_json(
        StatusCode::OK,
        json!({
            "controllerId": controller_id,
            "sessionId": session_id,
            "resourceId": resource_id,
            "threadId": thread_id,
            "modeId": state.get("currentModeId").and_then(Value::as_str),
            "modelId": state.get("currentModelId").and_then(Value::as_str),
            "running": running,
            "tasks": session_tasks(stored_tasks),
            "omProgress": display.om_progress(),
            "tokenUsage": display.token_usage(),
            "settings": Value::Object(settings),
        }),
        headers,
    )
}

/// `GET .../sessions/:id/threads`: the session's resource's threads, newest first, narrowed by a
/// `tags` JSON object of string values and capped by `limit`.
async fn thread_list_response(
    pool: &PgPool,
    sessions: &SessionRegistry,
    session_id: &str,
    query: Option<&str>,
    headers: &HeaderMap,
) -> Response {
    let resource = match sessions.get_session(session_id) {
        Some(live) => live.resource_id().to_owned(),
        None => match thread_resource(pool, session_id).await {
            Ok(resource) => resource.unwrap_or_else(|| session_id.to_owned()),
            Err(error) => {
                eprintln!("Native session lookup failed: {error}");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"error reading controller session"}),
                    headers,
                );
            }
        },
    };
    let mut tags = Map::new();
    let mut limit = None;
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match &*key {
            "tags" => {
                if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(&value) {
                    tags = object;
                    tags.retain(|key, value| is_tag_key(key) && value.is_string());
                }
            }
            "limit" => {
                limit = value
                    .parse::<f64>()
                    .ok()
                    .filter(|number| number.is_finite() && *number > 0.0);
            }
            _ => {}
        }
    }
    let page = match list_threads(
        pool,
        ThreadListArgs {
            page: 0,
            // Newest first: the SQL page holds only the first `limit` threads.
            per_page: Some(limit.map_or(PerPage::All, |number| {
                PerPage::Count((number as usize).min(9_007_199_254_740_991) as i64)
            })),
            order_by: ThreadOrder {
                field: ThreadOrderField::UpdatedAt,
                direction: SortDirection::Desc,
            },
            filter: ThreadFilter {
                resource_id: Some(resource.as_str()),
                metadata: (!tags.is_empty()).then_some(&tags),
            },
        },
    )
    .await
    {
        Ok(page) => page,
        Err(error) => {
            eprintln!("Native thread list failed: {error}");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"error listing threads"}),
                headers,
            );
        }
    };
    let threads = page
        .threads
        .into_iter()
        .map(|thread| {
            let tags = thread_tags(thread.metadata.as_ref());
            let mut item = json!({
                "id": thread.id,
                "title": thread.title,
                "updatedAt": thread.updated_at,
                "state": "idle",
            });
            if !tags.is_empty()
                && let Some(object) = item.as_object_mut()
            {
                object.insert("tags".to_owned(), Value::Object(tags));
            }
            item
        })
        .collect::<Vec<_>>();
    native_json(StatusCode::OK, json!({"threads": threads}), headers)
}

fn invalid_body(field: &str, message: String) -> Value {
    json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]})
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn store_failure(error: ThreadStateError) -> (StatusCode, Value) {
    eprintln!("Native session goal failed: {error}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error reading session goal"}),
    )
}

/// Factory's goal body checks (`session-goal.js`), run after the session lookup.
fn goal_fields<'a>(
    method: &Method,
    body: Option<&'a Value>,
) -> Result<&'a Map<String, Value>, Value> {
    let Some(Value::Object(object)) = body else {
        return Err(invalid_body(
            "root",
            "Invalid input: expected object, received undefined".to_owned(),
        ));
    };
    let kind = |field: &str| object.get(field).map_or("undefined", json_kind);
    if *method == Method::POST && !object.get("objective").is_some_and(Value::is_string) {
        return Err(invalid_body(
            "objective",
            format!(
                "Invalid input: expected string, received {}",
                kind("objective")
            ),
        ));
    }
    if object
        .get("maxRuns")
        .is_some_and(|value| !value.is_number())
    {
        return Err(invalid_body(
            "maxRuns",
            format!(
                "Invalid input: expected number, received {}",
                kind("maxRuns")
            ),
        ));
    }
    if *method == Method::PUT
        && object
            .get("status")
            .is_some_and(|status| !matches!(status.as_str(), Some("active" | "paused" | "done")))
    {
        return Err(invalid_body(
            "status",
            "Invalid option: expected one of \"active\"|\"paused\"|\"done\"".to_owned(),
        ));
    }
    if object
        .get("judgeModelId")
        .is_some_and(|value| !value.is_string())
    {
        return Err(invalid_body(
            "judgeModelId",
            format!(
                "Invalid input: expected string, received {}",
                kind("judgeModelId")
            ),
        ));
    }
    Ok(object)
}

/// Routes `/goal` on a started session over the thread's `goal` state. `None` for any other route.
async fn started_goal(
    pool: &PgPool,
    thread_id: &str,
    method: &Method,
    segments: &[&str],
    raw_body: Option<&[u8]>,
    body: Option<&Value>,
) -> Option<(StatusCode, Value)> {
    if segments.len() != 7 || segments[6] != "goal" {
        return None;
    }
    if !matches!(
        *method,
        Method::GET | Method::POST | Method::PUT | Method::DELETE
    ) {
        return None;
    }
    let store = match ThreadStateStore::new(pool.clone(), "public") {
        Ok(store) => store,
        Err(error) => return Some(store_failure(error)),
    };
    Some(
        goal_route(&store, thread_id, method, body, raw_body)
            .await
            .unwrap_or_else(store_failure),
    )
}

async fn goal_route(
    store: &ThreadStateStore,
    thread_id: &str,
    method: &Method,
    body: Option<&Value>,
    raw_body: Option<&[u8]>,
) -> Result<(StatusCode, Value), ThreadStateError> {
    if *method == Method::GET {
        let goal = store.get_state(thread_id, "goal").await?;
        return Ok((
            StatusCode::OK,
            goal.map_or_else(|| json!({}), |goal| json!({"goal":goal})),
        ));
    }
    if *method == Method::DELETE {
        store.delete_state(thread_id, "goal").await?;
        return Ok((StatusCode::OK, json!({"ok":true})));
    }
    let object = match goal_body(method, raw_body, body) {
        Ok(object) => object,
        Err(error) => return Ok((StatusCode::BAD_REQUEST, error)),
    };
    let now = now_millis();
    if *method == Method::POST {
        let Ok(id) = random_uuid(&SystemRandom::new()) else {
            return Ok((
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"error creating session goal"}),
            ));
        };
        let mut goal = json!({
            "id":id,
            "objective":object["objective"].clone(),
            "status":"active",
            "runsUsed":0,
            "activeDurationMs":0,
            "startedAt":now,
            "updatedAt":now,
        });
        for field in ["maxRuns", "judgeModelId"] {
            if let Some(value) = object.get(field) {
                goal[field] = value.clone();
            }
        }
        store.set_state(thread_id, "goal", &goal).await?;
        return Ok((StatusCode::OK, json!({"goal":goal})));
    }
    let Some(mut goal) = store.get_state(thread_id, "goal").await? else {
        return Ok((StatusCode::OK, json!({})));
    };
    let prior_paused = goal["status"] == "paused";
    if let Some(status) = object.get("status") {
        goal["status"] = status.clone();
    }
    let keep_reason = prior_paused && goal["status"] == "paused";
    if !keep_reason && let Some(record) = goal.as_object_mut() {
        record.remove("pausedReason");
    }
    if let Some(max_runs) = object
        .get("maxRuns")
        .filter(|value| value.as_f64().is_some_and(|number| number > 0.0))
    {
        goal["maxRuns"] = max_runs.clone();
    }
    if let Some(judge) = object.get("judgeModelId") {
        goal["judgeModelId"] = judge.clone();
    }
    goal["updatedAt"] = json!(now);
    store.set_state(thread_id, "goal", &goal).await?;
    Ok((StatusCode::OK, json!({"goal":goal})))
}

/// Body checks for a goal write: malformed JSON first, then Factory's field checks.
fn goal_body<'a>(
    method: &Method,
    raw_body: Option<&[u8]>,
    body: Option<&'a Value>,
) -> Result<&'a Map<String, Value>, Value> {
    if let (Some(bytes), None) = (raw_body, body)
        && !bytes.is_empty()
        && let Some(error) = malformed_body(bytes)
    {
        return Err(error);
    }
    goal_fields(method, body)
}

fn recognized_session_path(method: &Method, segments: &[&str]) -> bool {
    segments.len() >= 5
        && segments[1..3] == ["api", "agent-controller"]
        && segments[4] == "sessions"
        && match segments.len() {
            5 => *method == Method::POST,
            6 => *method == Method::GET,
            7 => {
                (*method == Method::GET && segments[6] == "threads")
                    || (*method == Method::POST
                        && matches!(
                            segments[6],
                            "threads"
                                | "messages"
                                | "steer"
                                | "follow-up"
                                | "abort"
                                | "tool-approval"
                                | "tool-suspension"
                                | "mode"
                                | "model"
                                | "thread"
                                | "notifications"
                                | "resource"
                                | "goal"
                        ))
                    || (*method == Method::GET
                        && matches!(
                            segments[6],
                            "stream" | "om" | "resources" | "goal" | "permissions"
                        ))
                    || (*method == Method::PUT && matches!(segments[6], "goal" | "state"))
                    || (*method == Method::DELETE && segments[6] == "goal")
            }
            8 => {
                ((*method == Method::DELETE || *method == Method::PUT) && segments[6] == "threads")
                    || (*method == Method::POST && matches!(segments[6], "threads" | "permissions"))
                    || (*method == Method::PUT
                        && segments[6] == "permissions"
                        && matches!(segments[7], "category" | "tool"))
            }
            9 => *method == Method::POST && segments[6] == "threads" && segments[8] == "owner",
            _ => false,
        }
}

pub(super) async fn handle(
    State(original_state): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(runs): Extension<Arc<LiveRunRegistry>>,
    Extension(credentials): Extension<Arc<ModelCredentials>>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let segments = path.split('/').collect::<Vec<_>>();
    let threads_list = request.method() == Method::GET
        && segments.len() == 7
        && segments[1..5] == ["api", "agent-controller", "code", "sessions"]
        && segments[6] == "threads";
    let static_route = request.method() == Method::GET
        && (path == "/api/agent-controller"
            || matches!(
                path.as_str(),
                "/api/agent-controller/code/modes"
                    | "/api/agent-controller/code/active-runs"
                    | "/api/agent-controller/code/models"
                    | "/api/agent-controller/code/workspace"
            ));
    let no_session_route = recognized_session_path(request.method(), &segments);
    let controller_read_route = request.method() == Method::GET
        && segments.len() == 5
        && segments[1..3] == ["api", "agent-controller"]
        && matches!(
            segments[4],
            "modes" | "active-runs" | "models" | "workspace"
        );
    let controller_route = path.starts_with("/api/agent-controller/");
    if !static_route && !no_session_route && !controller_route {
        return original::proxy(State(original_state), request).await;
    }
    if !plain_loopback_request(&request) && !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    let removed_session_scope = (no_session_route || threads_list)
        && request.uri().query().is_some_and(|query| {
            query.split('&').any(|parameter| {
                parameter.split_once('=').map_or(parameter, |(key, _)| key) == "sessionScope"
            })
        });
    if removed_session_scope {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error":"Invalid query parameters",
                "issues":[{
                    "field":"sessionScope",
                    "message":"sessionScope was removed; address the session by sessionId"
                }]
            }),
            request.headers(),
        );
    }
    let invalid_thread_limit = threads_list
        && request.uri().query().is_some_and(|query| {
            query.split('&').any(|parameter| {
                parameter.split_once('=').is_some_and(|(key, value)| {
                    key == "limit"
                        && !value.is_empty()
                        && value
                            .parse::<f64>()
                            .map_or(true, |number| !number.is_finite())
                })
            })
        });
    if invalid_thread_limit {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error":"Invalid query parameters",
                "issues":[{
                    "field":"limit",
                    "message":"Invalid input: expected number, received NaN"
                }]
            }),
            request.headers(),
        );
    }
    if threads_list {
        return thread_list_response(
            &storage.pool,
            &storage.sessions,
            segments[5],
            request.uri().query(),
            request.headers(),
        )
        .await;
    }
    if static_route {
        return native_json(
            StatusCode::OK,
            match static_body(&path) {
                Some(body) => body,
                None => json!({}),
            },
            request.headers(),
        );
    }
    if controller_read_route && segments.get(3).is_some_and(|id| *id != "code") {
        let id = segments.get(3).copied().map_or("", |value| value);
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(id),
            request.headers(),
        );
    }
    if !no_session_route {
        return original::proxy(State(original_state), request).await;
    }
    // A session resumes from storage on every request, as Mastra's `getExistingSession` does.
    let session_thread = match segments.get(5) {
        Some(session)
            if !session.is_empty()
                && !threads_list
                && path.starts_with("/api/agent-controller/") =>
        {
            match resolve_session_thread(&storage.pool, &storage.sessions, session).await {
                Ok(thread) => thread,
                Err(error) => {
                    eprintln!("Native session lookup failed: {error}");
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"error reading controller session"}),
                        request.headers(),
                    );
                }
            }
        }
        _ => None,
    };
    let viewer = resolve_request_auth(&request);
    let (parts, body) = request.into_parts();
    let contract = body_contract(&parts.method, &path);
    let goal_write = segments.len() == 7
        && segments[6] == "goal"
        && matches!(parts.method, Method::POST | Method::PUT);
    let raw_body = if contract.is_some() || goal_write {
        to_bytes(body, BODY_LIMIT).await.ok()
    } else {
        None
    };
    let parsed_body = raw_body
        .as_ref()
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
    if let Some(contract) = contract {
        let malformed = match (raw_body.as_deref(), parsed_body.as_ref()) {
            (Some(bytes), None) if !bytes.is_empty() => malformed_body(bytes),
            _ => None,
        };
        if let Some(error) =
            malformed.or_else(|| validation_failure(contract, parsed_body.as_ref()))
        {
            return native_json(StatusCode::BAD_REQUEST, error, &parts.headers);
        }
    }
    if segments.get(3).is_some_and(|id| *id != "code") {
        let id = segments.get(3).copied().map_or("", |value| value);
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(id),
            &parts.headers,
        );
    }
    if path.ends_with("/sessions") {
        // Factory's auth gate answers 401 `unauthorized` for a non-local request
        // (`auth.js:683`). A body-addressed create then passes the reach guard of
        // `session-access.js:173-181`, which answers 404 `Session not found` when the viewer
        // cannot reach the session or resource.
        if viewer.is_err() {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                &parts.headers,
            );
        }
        let addressed = |key: &str| {
            parsed_body
                .as_ref()
                .and_then(|body| body.get(key))
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
        };
        let session_id = addressed("sessionId");
        let resource_id = addressed("resourceId");
        if session_id.is_none() && resource_id.is_none() {
            // Empty ids address an anonymous session; Mastra still creates a thread with a fresh id.
            let Ok(response) = create_session_response(&SystemRandom::new()) else {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"error creating controller session"}),
                    &parts.headers,
                );
            };
            return native_json(StatusCode::OK, response, &parts.headers);
        }
        let thread_id = addressed("threadId");
        if let Some((status, response)) = addressed_create(
            &storage,
            &original_state,
            session_id,
            resource_id,
            thread_id,
        )
        .await
        {
            if let (StatusCode::OK, Ok(auth)) = (status, &viewer) {
                let registered = register_created_response(
                    &storage.sessions,
                    &auth.user_id,
                    &auth.org_id,
                    &response,
                    resource_id.is_some(),
                );
                if registered.is_err() {
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"error creating controller session"}),
                        &parts.headers,
                    );
                }
            }
            return native_json(status, response, &parts.headers);
        }
        let body = raw_body.map_or_else(Body::empty, Body::from);
        let response =
            original::proxy(State(original_state), Request::from_parts(parts, body)).await;
        return response;
    }
    if goal_write
        && parts.method == Method::POST
        && let Err(error) = goal_body(&parts.method, raw_body.as_deref(), parsed_body.as_ref())
    {
        return native_json(StatusCode::BAD_REQUEST, error, &parts.headers);
    }
    if let Some(thread_id) = session_thread.as_deref()
        && let Some((status, response)) = started_goal(
            &storage.pool,
            thread_id,
            &parts.method,
            &segments,
            raw_body.as_deref(),
            parsed_body.as_ref(),
        )
        .await
    {
        return native_json(status, response, &parts.headers);
    }
    if parts.method == Method::GET
        && segments.len() == 6
        && (session_thread.is_some() || storage.sessions.get_session(segments[5]).is_some())
    {
        let requested = parts.uri.query().and_then(|query| {
            form_urlencoded::parse(query.as_bytes())
                .find(|(key, _)| &**key == "threadId")
                .map(|(_, value)| value.into_owned())
                .filter(|value| !value.is_empty())
        });
        return session_state_response(
            &storage.pool,
            &storage.sessions,
            segments[3],
            segments[5],
            session_thread,
            requested.as_deref(),
            &parts.headers,
        )
        .await;
    }
    if parts.method == Method::POST && path.ends_with("/messages") {
        let live = segments.get(5).and_then(|id| storage.sessions.get_session(id));
        if let (Some(session), Ok(auth)) = (live, &viewer) {
            if session.owner_id() == auth.user_id.as_str() {
                let Some(model_id) = session_model_id() else {
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"agent controller has no build model"}),
                        &parts.headers,
                    );
                };
                let message = parsed_body
                    .as_ref()
                    .and_then(|body| body.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let turn = UserTurn {
                    author: Some(auth.user_id.clone()),
                    ..UserTurn::text(message)
                };
                dispatch_message(
                    session,
                    runs,
                    credentials,
                    storage.pool.clone(),
                    TurnPrincipal {
                        org_id: auth.org_id.clone(),
                        user_id: auth.user_id.clone(),
                        scope: CredentialScope::User,
                    },
                    model_id,
                    turn,
                );
                return native_json(StatusCode::OK, json!({"ok":true}), &parts.headers);
            }
        }
    }
    if session_thread.is_some() {
        // A live session is Mastra's to answer; only goal routes are native.
        let body = raw_body.map_or_else(Body::empty, Body::from);
        return original::proxy(State(original_state), Request::from_parts(parts, body)).await;
    }
    let session_id = segments.get(5).copied().map_or("", |value| value);
    let (status, error) = if path.ends_with("/owner") {
        (StatusCode::NOT_FOUND, json!({"error":"Thread not found"}))
    } else if path.ends_with("/resource") {
        (StatusCode::NOT_FOUND, json!({"error":"Session not found"}))
    } else {
        (StatusCode::NOT_FOUND, session_not_started(session_id))
    };
    native_json(status, error, &parts.headers)
}

#[cfg(test)]
mod session_state_tests {
    use super::session_tasks;
    use serde_json::json;

    #[test]
    fn a_valid_list_projects_only_the_task_snapshot_fields() {
        let stored = json!([
            {"id": "1", "content": "a", "status": "pending", "activeForm": "A", "extra": 1},
            {"id": "2", "content": "b", "status": "completed", "activeForm": "B"}
        ]);
        assert_eq!(
            session_tasks(Some(stored)),
            json!([
                {"id": "1", "content": "a", "status": "pending", "activeForm": "A"},
                {"id": "2", "content": "b", "status": "completed", "activeForm": "B"}
            ])
        );
    }

    #[test]
    fn one_ill_typed_item_hides_the_whole_list() {
        let stored = json!([
            {"id": "1", "content": "a", "status": "pending", "activeForm": "A"},
            {"id": "2", "content": "b", "status": "blocked", "activeForm": "B"}
        ]);
        assert_eq!(session_tasks(Some(stored)), json!([]));
    }

    #[test]
    fn a_missing_or_non_array_store_answers_an_empty_list() {
        assert_eq!(session_tasks(None), json!([]));
        assert_eq!(session_tasks(Some(json!({"id": "1"}))), json!([]));
    }
}
