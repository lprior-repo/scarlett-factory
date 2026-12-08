//! Native AgentController no-session contract.
//!
//! Scarlett fixes the controller id to `code` (`@mastra/factory/dist/factory.js:164`)
//! and configures `modes: false`; Code SDK turns that into its single Build mode
//! (`@mastra/code-sdk/dist/index.js:943`, `agents/modes/build.js:3-4`).
//! The list handler serializes these configured modes
//! (`agent-controller-iTmSe1qY.js:1290-1316`).
//!
//! Native-only Scarlett has no live Mastra session. This module reproduces
//! controller initialization reads, empty thread listings, request validation,
//! and the original not-started/not-found error branches. Successful operations
//! against an existing live session remain on Mastra: session recovery maps
//! SESSION_NOT_STARTED to 404 in `agent-controller-iTmSe1qY.js:211-233`, with
//! callers at `600-767,916-1206,1394-1614,1698-1978`. The special code transcript
//! endpoint remains the separate native route in `factory-router.rs`.

use axum::{
    body::{Body, to_bytes},
    extract::{Extension, Request, State},
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use mastra_contracts::v8_json_diagnostic::json_parse_error;
use mastra_pg::thread_session_store::{load_thread, load_thread_resource_id};
use ring::error::Unspecified;
use ring::rand::{SecureRandom, SystemRandom};
use sqlx::PgPool;

use super::factory_request_auth::resolve_request_auth;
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
        (&Method::POST, p) if p.ends_with("/goal") => Some(BodyContract::Required(&["objective"])),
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
    let issue = |field: &str, message: String| json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]});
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
    let integrations = session_integrations(storage, original)?;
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

/// The integrations a session row is reached through: the cold read's set, or the live set when
/// Mastra's original controller is disabled.
fn session_integrations(
    storage: &ProjectReads,
    original: &Original,
) -> Option<&'static [&'static str]> {
    storage
        .cold_session_integrations
        .or_else(|| matches!(original, Original::Disabled).then_some(storage.integrations))
}

/// Mastra's `transferOwnership` for a thread. Without a viewer the auth middleware answers first; the
/// session resolves to its thread's resource or to `sessionId`; the owner is the viewer. A stored owner that
/// is not a string falls back to the controller identity (`mastra-code`); a thread the viewer already owns
/// is left untouched. A zero-row or failed owner write answers Mastra's `Failed to persist owner` 500 (its
/// `setMetadata` wrap); a failed read answers the driver's message as a 500, as Mastra's `handleError` does.
async fn owner_transfer(
    storage: &ProjectReads,
    author: Option<&str>,
    session_id: &str,
    thread_id: &str,
) -> (StatusCode, Value) {
    let Some(author) = author else {
        return (
            StatusCode::UNAUTHORIZED,
            json!({"error":"Authentication required"}),
        );
    };
    // Mastra's `withThreadOwnershipMutex` serializes the whole transfer per thread (`agent-controller-uT4kW9LT.js:2244-2264`).
    let _ownership = storage.thread_owner_locks.lock(thread_id).await;
    let resource_id = match load_thread_resource_id(&storage.pool, session_id).await {
        Ok(Some(resource)) => resource
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| session_id.to_owned()),
        Ok(None) => session_id.to_owned(),
        Err(error) => return owner_read_failure(&error),
    };
    match load_thread_resource_id(&storage.pool, thread_id).await {
        Ok(Some(resource)) if resource.as_deref() == Some(resource_id.as_str()) => {}
        Ok(_) => return (StatusCode::NOT_FOUND, json!({"error":"Thread not found"})),
        Err(error) => return owner_read_failure(&error),
    }
    let row = sqlx::query_as::<_, (Option<String>, Option<String>)>(
        r#"SELECT jsonb_typeof(metadata->'ownerId'), metadata->>'ownerId' FROM mastra_threads WHERE id = $1"#,
    )
    .bind(thread_id)
    .fetch_optional(&storage.pool)
    .await;
    let (kind, owner) = match row {
        Ok(Some(row)) => row,
        Ok(None) => return (StatusCode::NOT_FOUND, json!({"error":"Thread not found"})),
        Err(error) => return owner_read_failure(&error),
    };
    let current = match kind.as_deref() {
        Some("string") => owner.unwrap_or_else(|| CONTROLLER_OWNER_ID.to_owned()),
        _ => CONTROLLER_OWNER_ID.to_owned(),
    };
    if current != author {
        let updated = sqlx::query(
            r#"UPDATE mastra_threads SET metadata = jsonb_set(COALESCE(metadata, '{}'::jsonb), '{ownerId}', to_jsonb($2::text)), "updatedAt" = NOW(), "updatedAtZ" = NOW() WHERE id = $1"#,
        )
        .bind(thread_id)
        .bind(author)
        .execute(&storage.pool)
        .await;
        let persist_failure = || {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":format!("Failed to persist owner for thread: {thread_id}")}),
            )
        };
        if !matches!(updated, Ok(result) if result.rows_affected() == 1) {
            return persist_failure();
        }
        // Mastra re-reads the owner before emitting and throws when it does not match (`agent-controller-uT4kW9LT.js:2254-2256`).
        let persisted = sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT metadata->>'ownerId' FROM mastra_threads WHERE id = $1"#,
        )
        .bind(thread_id)
        .fetch_optional(&storage.pool)
        .await;
        match persisted {
            Ok(Some(Some(owner))) if owner == author => {}
            Ok(_) => return persist_failure(),
            Err(error) => return owner_read_failure(&error),
        }
    }
    (StatusCode::OK, json!({"ok":true,"ownerId":author}))
}

/// The driver's message for a failed owner read or write, answered as a 500 like Mastra's `handleError`.
fn owner_read_failure(error: &sqlx::Error) -> (StatusCode, Value) {
    let message = match error {
        sqlx::Error::Database(database) => database.message().to_owned(),
        other => other.to_string(),
    };
    (StatusCode::INTERNAL_SERVER_ERROR, json!({"error": message}))
}

/// The controller identity's owner (`identity.getOwnerId()`), the `ownerId` a thread is created with.
const CONTROLLER_OWNER_ID: &str = "mastra-code";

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

fn static_body(path: &str, segments: &[&str]) -> Option<Value> {
    match path {
        "/api/agent-controller" => Some(json!({"agentControllers":[{"id":"code"}]})),
        "/api/agent-controller/code/modes" => {
            Some(json!({"modes":[{"id":"build","name":"Build"}]}))
        }
        "/api/agent-controller/code/active-runs" => Some(json!({"runs":[]})),
        "/api/agent-controller/code/models" => Some(json!({"models":[]})),
        "/api/agent-controller/code/workspace" => Some(json!({"hasWorkspace":true,"isReady":true})),
        _ if segments.len() == 7
            && segments[1..5] == ["api", "agent-controller", "code", "sessions"]
            && segments[6] == "threads" =>
        {
            Some(json!({"threads":[]}))
        }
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
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let segments = path.split('/').collect::<Vec<_>>();
    let static_route = request.method() == Method::GET
        && (path == "/api/agent-controller"
            || matches!(
                path.as_str(),
                "/api/agent-controller/code/modes"
                    | "/api/agent-controller/code/active-runs"
                    | "/api/agent-controller/code/models"
                    | "/api/agent-controller/code/workspace"
            )
            || (segments.len() == 7
                && segments[1..5] == ["api", "agent-controller", "code", "sessions"]
                && segments[6] == "threads"));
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
    let removed_session_scope = (no_session_route || (static_route && path.ends_with("/threads")))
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
    let invalid_thread_limit = static_route
        && path.ends_with("/threads")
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
    if static_route {
        return native_json(
            StatusCode::OK,
            match static_body(&path, &segments) {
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
    let viewer = resolve_request_auth(&request);
    let (parts, body) = request.into_parts();
    let contract = body_contract(&parts.method, &path);
    let reads_body = contract.is_some() || path.ends_with("/owner");
    let raw_body = if reads_body {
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
            return native_json(status, response, &parts.headers);
        }
        let body = raw_body.map_or_else(Body::empty, Body::from);
        return original::proxy(State(original_state), Request::from_parts(parts, body)).await;
    }
    let session_id = segments.get(5).copied().map_or("", |value| value);
    if path.ends_with("/owner") {
        let thread_id = segments.get(7).copied().map_or("", |value| value);
        let author = viewer.as_ref().ok().map(|auth| auth.user_id.as_str());
        let (status, response) = owner_transfer(&storage, author, session_id, thread_id).await;
        return native_json(status, response, &parts.headers);
    }
    let (status, error) = if path.ends_with("/resource") {
        (StatusCode::NOT_FOUND, json!({"error":"Session not found"}))
    } else {
        (StatusCode::NOT_FOUND, session_not_started(session_id))
    };
    native_json(status, error, &parts.headers)
}
