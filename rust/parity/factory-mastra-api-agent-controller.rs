#[path = "factory-mastra-api-agent-controller-lifecycle.rs"]
mod lifecycle;

pub(super) use lifecycle::{Registry, ensure_thread};

#[path = "factory-mastra-api-agent-controller-threads.rs"]
mod threads;

#[path = "factory-mastra-api-agent-controller-thread-messages.rs"]
mod thread_messages;

#[path = "factory-mastra-api-agent-controller-stream.rs"]
mod stream;

#[path = "factory-mastra-api-agent-controller-model.rs"]
mod model;
#[path = "factory-controller-resource-write-glm.rs"]
mod resource_write;

#[path = "factory-controller-workspace.rs"]
mod workspace;

#[path = "factory-controller-mode-glm.rs"]
mod mode;
#[path = "factory-controller-om-read-glm.rs"]
mod om_read;
#[path = "factory-controller-state-write-glm.rs"]
mod state_write;
#[path = "factory-controller-thread-switch-glm.rs"]
mod thread_switch;

#[path = "factory-controller-thread-rename-glm.rs"]
mod thread_rename;

#[path = "factory-controller-permissions-read-glm.rs"]
mod permissions_read;
#[path = "factory-controller-permissions-write-5090.rs"]
mod permissions_write;

#[path = "factory-controller-abort-glm.rs"]
mod abort;
#[path = "factory-controller-thread-clone-glm.rs"]
mod thread_clone;
#[path = "factory-controller-thread-create-glm.rs"]
mod thread_create;
#[path = "factory-controller-thread-delete-glm.rs"]
mod thread_delete;

#[path = "factory-controller-goal-view-glm.rs"]
mod goal_view;

#[path = "factory-controller-thread-owner-glm.rs"]
mod thread_owner;

#[path = "factory-controller-resource-view-glm.rs"]
mod resource_view;

#[path = "factory-mastra-api-agent-controller-steer.rs"]
mod steer;

#[path = "factory-controller-active-run-glm.rs"]
mod active_run;
#[path = "factory-mastra-api-agent-controller-approval.rs"]
mod approval;
#[path = "factory-controller-turn.rs"]
mod turn;

pub(super) use turn::TurnRuntime;

use std::sync::Arc;

use axum::{
    body::{Body, to_bytes},
    extract::{Extension, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};

use mastra_contracts::v8_json_diagnostic::json_parse_error;
use mastra_pg::thread_session_store::load_thread;
use ring::error::Unspecified;
use ring::rand::{SecureRandom, SystemRandom};
use sqlx::PgPool;

use super::factory_request_auth::resolve_request_auth;
use super::{
    Original, ProjectReads, factory_session_reads, local_mutation_request, native_json, original,
    plain_loopback_request,
};

const BODY_LIMIT: usize = 4_718_592;
async fn malformed_json_body(body: Body, headers: &HeaderMap) -> Option<Response> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !content_type.contains("application/json") {
        return None;
    }
    let bytes = to_bytes(body, BODY_LIMIT).await.ok()?;
    let text = String::from_utf8_lossy(&bytes);
    if text.trim().is_empty() {
        return None;
    }
    serde_json::from_slice::<Value>(&bytes).err().map(|error| {
        let message = json_parse_error(&text).unwrap_or_else(|| error.to_string());
        native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "body",
                    "message": message
                }]
            }),
            headers,
        )
    })
}

#[derive(Clone, Copy)]
enum BodyContract {
    Required(&'static [&'static str]),
    Object,
}

fn body_contract(method: &Method, path: &str) -> Option<BodyContract> {
    match (method, path) {
        (&Method::POST, p) if p.ends_with("/messages") => {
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
        (&Method::PUT, p) if p.ends_with("/goal") => Some(BodyContract::Object),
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
        let received = body.map_or("undefined", json_kind);
        return Some(issue(
            "root",
            format!("Invalid input: expected object, received {received}"),
        ));
    };
    let fields = match contract {
        BodyContract::Required(fields) => fields,
        BodyContract::Object => return None,
    };
    fields.iter().find_map(|field| {
        let valid = object.get(*field).is_some_and(|value| match *field {
            "approved" => value.is_boolean(),
            "resumeData" => true,
            "state" => value.is_object(),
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
    })
}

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

fn create_session_response(random: &dyn SecureRandom) -> Result<Value, Unspecified> {
    Ok(json!({
        "controllerId":"code",
        "sessionId":"",
        "resourceId":"",
        "threadId":random_uuid(random)?,
    }))
}

fn resource_session_response(
    resource_id: &str,
    random: &dyn SecureRandom,
) -> Result<Value, Unspecified> {
    Ok(json!({
        "controllerId":"code",
        "sessionId":resource_id,
        "resourceId":resource_id,
        "threadId":random_uuid(random)?,
    }))
}

async fn addressed_create(
    storage: &ProjectReads,
    session_id: Option<&str>,
    resource_id: Option<&str>,
    thread_id: Option<&str>,
) -> Option<(StatusCode, Value)> {
    let integrations = storage
        .cold_session_integrations
        .or(Some(storage.integrations))?;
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
            match create_addressed_thread(&storage.pool, target, resource_id, thread_id).await {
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
    match resource_session_response(target, &SystemRandom::new()) {
        Ok(response) => Some((StatusCode::OK, response)),
        Err(_) => Some((
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"error creating controller session"}),
        )),
    }
}

async fn create_addressed_thread(
    pool: &PgPool,
    target: &str,
    resource_id: Option<&str>,
    thread_id: &str,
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
            let Some(metadata) = initial_thread_metadata() else {
                return Ok((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"error creating controller session"}),
                ));
            };
            sqlx::query(
                r#"INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","createdAtZ","updatedAt","updatedAtZ")
                   VALUES ($1,$2,'',$3,NOW(),NOW(),NOW(),NOW()) ON CONFLICT (id) DO NOTHING"#,
            )
            .bind(thread_id)
            .bind(&resource)
            .bind(metadata)
            .execute(pool)
            .await?;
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

async fn thread_resource(pool: &PgPool, thread_id: &str) -> Result<Option<String>, sqlx::Error> {
    Ok(load_thread(pool, thread_id)
        .await?
        .and_then(|thread| thread.resource_id))
}

fn initial_thread_metadata() -> Option<Value> {
    let (_, pack) = mastra_settings_core::packs::get_builtin_mode_pack("openai")?;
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
        "resumeData" => "object",
        "state" => "record",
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
                (*method == Method::GET && segments[6] == "mode")
                    || (*method == Method::PUT && segments[6] == "mode")
                    || (*method == Method::GET && segments[6] == "threads")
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
                    || (matches!(
                        *method,
                        Method::GET | Method::POST | Method::PUT | Method::DELETE | Method::PATCH
                    ) && segments[6] == "active")
            }
            8 => {
                ((*method == Method::DELETE || *method == Method::PUT) && segments[6] == "threads")
                    || (*method == Method::POST && matches!(segments[6], "threads" | "permissions"))
            }
            9 => *method == Method::POST && segments[6] == "threads" && segments[8] == "owner",
            _ => false,
        }
}

pub(super) async fn handle(
    State(original_state): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<Registry>>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let segments = path.split('/').collect::<Vec<_>>();
    let create_controller = match segments.as_slice() {
        ["", "api", "agent-controller", controller, "sessions"]
            if request.method() == Method::POST =>
        {
            Some(*controller)
        }
        _ => None,
    };
    if request.method() == Method::GET
        && let [
            "",
            "api",
            "agent-controller",
            controller_id,
            "sessions",
            session_id,
            "threads",
        ] = segments.as_slice()
    {
        return threads::handle(
            original_state,
            storage,
            &registry,
            controller_id,
            session_id,
            request,
        )
        .await;
    }
    if request.method() == Method::GET
        && let [
            "",
            "api",
            "agent-controller",
            controller_id,
            "sessions",
            session_id,
            "threads",
            thread_id,
            "messages",
        ] = segments.as_slice()
    {
        return thread_messages::handle(
            original_state,
            storage,
            &registry,
            controller_id,
            session_id,
            thread_id,
            request,
        )
        .await;
    }
    if request.method() == Method::PUT
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "permissions",
            kind,
        ] = segments.as_slice()
        && matches!(*kind, "category" | "tool")
    {
        let query = request.uri().query().map(str::to_owned);
        let (parts, body) = request.into_parts();
        return permissions_write::handle(
            &storage,
            &registry,
            controller,
            session,
            kind,
            query.as_deref(),
            body,
            &parts.headers,
        )
        .await;
    }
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
    let removed_session_scope = no_session_route
        && !segments.get(6).is_some_and(|leaf| *leaf == "active")
        && request.uri().query().is_some_and(|query| {
            query.split('&').any(|parameter| {
                parameter.split_once('=').map_or(parameter, |(key, _)| key) == "sessionScope"
            })
        });
    if let Some(controller) = create_controller {
        let (parts, body) = request.into_parts();
        let parsed = to_bytes(body, BODY_LIMIT)
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        return lifecycle::handle(
            &registry,
            &storage,
            controller,
            parsed.as_ref(),
            removed_session_scope,
            &parts.headers,
        )
        .await;
    }
    if removed_session_scope {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error":"Invalid query parameters",
                "issues":[{
                    "field":"sessionScope",
                    "message":lifecycle::REMOVED_SCOPE
                }]
            }),
            request.headers(),
        );
    }
    if workspace::route_controller(&path).is_some() {
        let init = match sqlx::query_scalar::<_, i32>("SELECT 1")
            .fetch_one(&storage.pool)
            .await
        {
            Ok(_) => workspace::Init::Complete,
            Err(_) => workspace::Init::Failed {
                message: None,
                status: None,
            },
        };
        let controllers = std::collections::HashMap::from([("code".to_owned(), ())]);
        return match workspace::try_handle(&controllers, &init, request) {
            Some(answer) => answer,
            None => native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Not Found"}),
                &axum::http::HeaderMap::new(),
            ),
        };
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
    if request.method() == Method::GET
        && let ["", "api", "agent-controller", _, "sessions", _, "mode"] = segments.as_slice()
    {
        return mode::method_not_found();
    }
    if request.method() == Method::GET
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            leaf,
        ] = segments.as_slice()
    {
        if *leaf == "stream" {
            return stream::handle(&registry, &storage, controller, session, request).await;
        }
        if *leaf == "om" {
            let live_thread = registry.thread_for(session).await;
            return om_read::handle(
                original_state,
                &storage,
                &registry,
                live_thread,
                controller,
                session,
                request,
            )
            .await;
        }
        if *leaf == "permissions" {
            return permissions_read::handle(
                original_state,
                storage,
                &registry,
                controller,
                session,
                request,
            )
            .await;
        }
        if *leaf == "active" {
            return active_run::handle(original_state, request).await;
        }
        if *leaf == "goal" {
            return goal_view::handle(
                original_state,
                storage,
                &registry,
                controller,
                session,
                request,
            )
            .await;
        }
        if *leaf == "resources" {
            let live_thread = registry.thread_for(session).await;
            return resource_view::handle(
                original_state,
                &storage,
                &registry,
                live_thread,
                controller,
                session,
                request,
            )
            .await;
        }
    }
    if request.method() == Method::GET
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
        ] = segments.as_slice()
    {
        return om_read::handle_overview(
            original_state,
            &storage,
            &registry,
            controller,
            session,
            request,
        )
        .await;
    }
    if request.method() == Method::POST
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            action,
        ] = segments.as_slice()
        && matches!(*action, "steer" | "follow-up")
    {
        let (parts, body) = request.into_parts();
        let raw_body = to_bytes(body, steer::BODY_LIMIT)
            .await
            .ok()
            .map(|bytes| bytes.to_vec());
        let live_resource = registry.resource_for(session).await;
        let integrations: &[&str] = if storage.integrations.contains(&"gitlab") {
            &["github", "gitlab"]
        } else {
            &["github"]
        };
        return steer::handle(
            &storage.pool,
            integrations,
            steer::SteerRequest {
                controller_id: controller,
                session_id: session,
                follow_up: *action == "follow-up",
                live_resource: live_resource.as_deref(),
                raw_body,
                headers: &parts.headers,
            },
        )
        .await;
    }
    let viewer = resolve_request_auth(&request);
    let (parts, body) = request.into_parts();
    if parts.method == Method::POST
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "abort",
        ] = segments.as_slice()
    {
        return abort::handle(
            &registry,
            &storage,
            controller,
            session,
            body,
            &parts.headers,
        )
        .await;
    }
    if parts.method == Method::POST
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "threads",
        ] = segments.as_slice()
    {
        let raw_body = to_bytes(body, BODY_LIMIT).await.ok();
        return thread_create::handle(
            &registry,
            &storage,
            controller,
            session,
            raw_body.as_deref(),
            &parts.headers,
        )
        .await;
    }
    if parts.method == Method::DELETE
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "threads",
            thread,
        ] = segments.as_slice()
    {
        return thread_delete::handle(
            &registry,
            &storage,
            controller,
            session,
            thread,
            &parts.headers,
        )
        .await;
    }
    if parts.method == Method::POST
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "threads",
            thread,
            "owner",
        ] = segments.as_slice()
    {
        return thread_owner::handle(
            &registry,
            &storage,
            controller,
            session,
            thread,
            body,
            &parts.headers,
        )
        .await;
    }
    let contract = body_contract(&parts.method, &path);
    let raw_body = match contract {
        Some(_) => to_bytes(body, BODY_LIMIT).await.ok(),
        None => None,
    };
    let parsed_body = raw_body
        .as_ref()
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
    if parts.method == Method::PUT
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "threads",
            thread,
        ] = segments.as_slice()
    {
        return thread_rename::handle(
            &storage,
            &registry,
            controller,
            session,
            thread,
            raw_body.as_deref(),
            &parts.headers,
        )
        .await;
    }
    if parts.method == Method::POST
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "threads",
            "clone",
        ] = segments.as_slice()
    {
        return thread_clone::handle(
            &storage,
            &registry,
            controller,
            session,
            raw_body.as_deref(),
            &parts.headers,
        )
        .await;
    }

    if parts.method == Method::POST
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "resource",
        ] = segments.as_slice()
    {
        return resource_write::set_resource(
            &storage,
            &registry,
            controller,
            session,
            parsed_body.as_ref(),
            raw_body
                .as_deref()
                .and_then(|bytes| resource_write::multipart_resource_target(&parts.headers, bytes)),
            &parts.headers,
        )
        .await;
    }
    if parts.method == Method::POST
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "model",
        ] = segments.as_slice()
    {
        return model::select(
            &registry,
            &storage,
            controller,
            session,
            raw_body.as_deref(),
            &parts.headers,
        )
        .await;
    }
    if parts.method == Method::POST
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            route,
        ] = segments.as_slice()
        && matches!(*route, "tool-approval" | "tool-suspension")
    {
        return approval::handle(
            &registry,
            &storage,
            controller,
            session,
            route,
            raw_body.as_deref(),
            &parts.headers,
        )
        .await;
    }
    if parsed_body.is_none()
        && let Some(raw) = raw_body.as_ref()
        && let Ok(text) = std::str::from_utf8(raw)
        && !text.trim().is_empty()
        && let Some(message) = mastra_contracts::v8_json_diagnostic::json_parse_error(text)
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": [{"field": "body", "message": message}]
            }),
            &parts.headers,
        );
    }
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
    if parts.method == Method::POST
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "messages",
        ] = segments.as_slice()
        && let Some(runtime) = parts.extensions.get::<Arc<turn::TurnRuntime>>().cloned()
        && runtime.enabled()
    {
        return turn::handle_message(
            &runtime,
            &registry,
            &storage,
            controller,
            session,
            parsed_body.as_ref(),
            &parts.headers,
        )
        .await;
    }
    if matches!(parts.method, Method::POST | Method::PUT)
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "mode",
        ] = segments.as_slice()
    {
        return if parts.method == Method::POST {
            mode::switch(
                &registry,
                &storage,
                controller,
                session,
                parsed_body.as_ref(),
                &parts.headers,
            )
            .await
        } else {
            mode::method_not_found()
        };
    }
    if parts.method == Method::PUT
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "state",
        ] = segments.as_slice()
    {
        return state_write::handle(
            &storage,
            &registry,
            controller,
            session,
            parsed_body.as_ref(),
            &parts.headers,
        )
        .await;
    }
    if matches!(
        parts.method,
        Method::POST | Method::PUT | Method::DELETE | Method::PATCH
    ) && let ["", "api", "agent-controller", _, "sessions", _, "active"] = segments.as_slice()
    {
        return active_run::handle_write(&parts.headers).await;
    }
    if parts.method == Method::POST
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "thread",
        ] = segments.as_slice()
    {
        return thread_switch::handle(
            &registry,
            &storage,
            controller,
            session,
            parsed_body.as_ref(),
            &parts.headers,
        )
        .await;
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
        if let Some((status, response)) =
            addressed_create(&storage, session_id, resource_id, thread_id).await
        {
            return native_json(status, response, &parts.headers);
        }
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
mod state_write_replay_tests {
    use super::{body_contract, validation_failure};
    use axum::http::Method;
    use serde_json::{Value, json};

    #[test]
    fn invalid_state_requests_match_original_capture() -> Result<(), Box<dyn std::error::Error>> {
        let capture = serde_json::from_str::<Value>(include_str!(
            "factory-controller-state-write-glm-original.json"
        ))?;
        let requests = capture
            .get("requests")
            .and_then(Value::as_array)
            .ok_or_else(|| std::io::Error::other("capture has no requests"))?;
        let route = "/api/agent-controller/code/sessions/state-write-live/state";
        let contract = body_contract(&Method::PUT, route)
            .ok_or_else(|| std::io::Error::other("state route has no body contract"))?;
        [
            ("state-missing", Some(json!({}))),
            ("state-null", Some(json!({"state":null}))),
            ("state-boolean", Some(json!({"state":false}))),
            ("state-number", Some(json!({"state":1}))),
            ("state-string", Some(json!({"state":"x"}))),
            ("state-array", Some(json!({"state":[]}))),
            ("root-null", Some(Value::Null)),
            ("root-array", Some(json!([]))),
            ("state-empty-body", None),
        ]
        .into_iter()
        .try_for_each(|(name, input)| {
            let request = requests
                .iter()
                .find(|request| request.get("name").and_then(Value::as_str) == Some(name))
                .ok_or_else(|| std::io::Error::other(format!("missing capture case {name}")))?;
            let status = request.get("status").and_then(Value::as_u64);
            assert_eq!(status, Some(400), "{name}");
            let expected = request
                .get("body")
                .cloned()
                .ok_or_else(|| std::io::Error::other(format!("missing body for {name}")))?;
            assert_eq!(
                validation_failure(contract, input.as_ref()),
                Some(expected),
                "{name}"
            );
            Ok::<(), Box<dyn std::error::Error>>(())
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod test_support {
    use super::{ProjectReads, Registry};

    pub(super) fn registry() -> Registry {
        let (_shutdown, receiver) = tokio::sync::watch::channel(false);
        Registry::new(receiver)
    }

    pub(super) fn storage() -> ProjectReads {
        storage_at("postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity")
    }

    pub(super) fn storage_at(url: &str) -> ProjectReads {
        let pool = sqlx::PgPool::connect_lazy(url).expect("lazy pool");
        let sandbox_key = crate::units::SandboxEnvKey::from_config(
            "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
        )
        .expect("synthetic key");
        let readiness = crate::units::IntegrationReadiness::new(pool.clone(), sandbox_key.clone());
        ProjectReads {
            pool,
            split_window: crate::units::SplitWindow::default(),
            integrations: &[],
            session_repository_registered: false,
            version_control_configured: false,
            sessions: std::sync::Arc::new(dev::session_runtime::test_registry()),
            native_features: false,
            mcp_configuration: None,
            absent_integration_status: false,
            cold_session_integrations: None,
            cold_run_queue: false,
            sandbox_env_key: sandbox_key,
            cold_model_catalog: false,
            catalog_state: crate::catalog_environment::CatalogState::Unavailable,
            provider_check_client: Default::default(),
            gitlab: None,
            github_webhook_secret: String::new(),
            github_app: None,
            gitlab_webhook_secret: String::new(),
            local_factory_settings: false,
            integrations_readiness: readiness,
            run_slots: factory_dispatcher::slots::SlotsLedger::new(),
            dispatch_limits: mastra_contracts::factory_dispatch_policy::DispatchLimits::new(
                Some(8.0),
                Some(2.0),
            ),
        }
    }
}
