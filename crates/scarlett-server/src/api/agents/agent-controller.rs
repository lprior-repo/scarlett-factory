#[path = "agent-controller-lifecycle.rs"]
pub(in crate::units) mod lifecycle;

pub(super) use lifecycle::{
    ModelSwitch, Registry, bind_run_api_session, build_model, ensure_thread, open_sandbox_thread,
};

#[path = "agent-controller-threads.rs"]
mod threads;

#[path = "agent-controller-thread-messages.rs"]
mod thread_messages;

#[path = "agent-controller-stream.rs"]
mod stream;

#[path = "agent-controller-model.rs"]
mod model;
#[path = "controller-resource-write.rs"]
mod resource_write;

#[path = "controller-workspace.rs"]
mod workspace;

#[path = "controller-mode.rs"]
mod mode;
#[path = "controller-om-read.rs"]
pub(super) mod om_read;
#[path = "controller-state-write.rs"]
mod state_write;
#[path = "controller-thread-switch.rs"]
pub(in crate::units) mod thread_switch;

#[path = "controller-thread-rename.rs"]
mod thread_rename;

#[path = "controller-permissions-read.rs"]
mod permissions_read;
#[path = "controller-permissions-write.rs"]
mod permissions_write;

#[path = "controller-abort.rs"]
pub(super) mod abort;
#[path = "controller-thread-clone.rs"]
pub(in crate::units) mod thread_clone;
#[path = "controller-thread-create.rs"]
mod thread_create;
#[path = "controller-thread-delete.rs"]
mod thread_delete;

#[path = "controller-goal-view.rs"]
mod goal_view;
pub(super) use goal_view::{
    delete_goal, set_agent_goal, set_goal, update_agent_goal, update_goal, validate_goal_body,
};
#[path = "controller-notifications.rs"]
mod notifications;

#[path = "controller-thread-owner.rs"]
mod thread_owner;

#[path = "controller-resource-view.rs"]
mod resource_view;

async fn denied_session<E: From<sqlx::Error>>(
    pool: &sqlx::PgPool,
    session_id: &str,
    integrations: &[&str],
    headers: &axum::http::HeaderMap,
    failed: fn(E, &axum::http::HeaderMap) -> axum::response::Response,
) -> axum::response::Response {
    use crate::units::session_reads::{reaches_resource, thread_row};

    let resource = match thread_row(pool, session_id).await {
        Ok(row) => row.and_then(|thread| thread.resource_id),
        Err(error) => return failed(error.into(), headers),
    };
    if let Some(resource) = resource {
        match reaches_resource(pool, &resource, integrations).await {
            Ok(true) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    session_not_started(session_id),
                    headers,
                );
            }
            Ok(false) => {}
            Err(error) => return failed(error.into(), headers),
        }
    }
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Session not found"}),
        headers,
    )
}

#[path = "agent-controller-steer.rs"]
mod steer;

#[path = "controller-active-run.rs"]
mod active_run;
#[path = "agent-controller-approval.rs"]
pub(super) mod approval;
#[path = "controller-pending-invocations.rs"]
pub(super) mod pending;
#[path = "controller-turn.rs"]
mod turn;
pub(in crate::units) use turn::tool_grants;

use super::agent_generate::RESERVED_QUEUE_THREAD_ERROR;
pub(in crate::units) use turn::TurnReadinessError;
pub(in crate::units) use turn::TurnRuntime as ControllerTurnRuntime;
pub(in crate::units) use turn::{
    RunApiTurnHandle, RunApiTurnOutcome, FailureLabel, FleetAdmission, FleetAdmissionFailure,
    FleetKickoff, FleetPreflightError, FleetPrepareError, TurnStartError, UNANSWERED_REQUEST,
    abort_run_api_turn, dispatch_run_api_turn, failure_label, run_experiment_trial,
};
pub(super) use turn::{
    TurnDisposition, TurnMeter, TurnRuntime, completion_token_usage, submit_message,
};

use std::sync::Arc;

use axum::{
    body::{Body, to_bytes},
    extract::{Extension, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{Original, ProjectReads, local_mutation_request, native_json, plain_loopback_request};
use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;
use scarlett_runtime::live_sessions::live_runs::{
    ActiveRunSnapshot, ActiveRunsSnapshot, LiveRunRegistry,
};

impl Registry {
    pub(super) async fn active_thread(
        &self,
        storage: &ProjectReads,
        session_id: &str,
        scope: Option<&super::contract::ProjectScope>,
    ) -> Result<Option<String>, sqlx::Error> {
        let mut sessions = self.shard(session_id).lock().await;
        match lifecycle::resume_session_in(&mut sessions, storage, session_id, scope).await {
            Ok(session) => Ok(session
                .filter(|s| !s.thread.is_empty())
                .map(|s| s.thread.clone())),
            Err(lifecycle::CreateError::Database(error)) => Err(error),
            Err(_) => Ok(None),
        }
    }
}

const BODY_LIMIT: usize = 4_718_592;
fn json_request(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("application/json"))
}

pub(super) async fn malformed_json_body(body: Body, headers: &HeaderMap) -> Option<Response> {
    if !json_request(headers) {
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

pub(super) fn invalid_body_response(issues: Vec<Value>, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":issues}),
        headers,
    )
}

fn validation_failure(contract: BodyContract, body: Option<&Value>) -> Option<Vec<Value>> {
    let issue = |field: &str, message: String| json!({"field":field,"message":message});
    let Some(Value::Object(object)) = body else {
        let received = body.map_or("undefined", json_kind);
        return Some(vec![issue(
            "root",
            format!("Invalid input: expected object, received {received}"),
        )]);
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
            vec![issue(
                field,
                format!(
                    "Invalid input: expected {}, received {received}",
                    expected_kind(field)
                ),
            )]
        })
    })
}

fn malformed_body(bytes: &[u8]) -> Option<Vec<Value>> {
    json_parse_error(&String::from_utf8_lossy(bytes))
        .map(|message| vec![json!({"field":"body","message":message})])
}

use scarlett_core::domain::js_text::json_type_name as json_kind;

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
        "/api/agent-controller/code/modes" => Some(json!({"modes":[
            {"id":"build","name":"Build"},
            {"id":"plan","name":"Plan"}
        ]})),
        "/api/agent-controller/code/models" => Some(json!({"models":[]})),
        _ => None,
    }
}

const THREAD_HEADER: &str = "x-scarlett-thread";

fn thread_header_mismatch(headers: &HeaderMap, active: Option<&str>) -> bool {
    headers.get(THREAD_HEADER).is_some_and(|expected| {
        active.is_none_or(|thread| expected.as_bytes() != thread.as_bytes())
    })
}

fn thread_conflict(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({"error":"This thread is no longer active for this session."}),
        headers,
    )
}

async fn active_runs_body(
    storage: &ProjectReads,
    live_runs: &LiveRunRegistry,
    scope: Option<&super::contract::ProjectScope>,
) -> Result<Value, sqlx::Error> {
    let ActiveRunsSnapshot {
        runs: snapshots,
        truncated,
    } = live_runs.active_runs();
    if snapshots.is_empty() {
        return Ok(active_runs_response(Vec::new(), truncated));
    }
    let thread_ids = snapshots
        .iter()
        .map(|run| run.thread_id.as_str())
        .collect::<Vec<_>>();
    let org_id = scope.map(super::contract::ProjectScope::org_id);
    let project_id = scope.map(super::contract::ProjectScope::project_id);
    let rows = sqlx::query_as::<_, (String, Option<String>, Option<String>)>(
        r#"SELECT t.id, t."resourceId", t.metadata->>'factorySessionId'
           FROM scarlett_threads t
           WHERE t.id = ANY($1) AND t.metadata->>'ownerId' IN ('local', 'scarlett-code')
             AND ($2::text IS NULL OR (t.org_id = $2 AND t.project_id = $3) OR (t.org_id IS NULL AND EXISTS (
                 SELECT 1 FROM source_control_sessions s
                 LEFT JOIN factory_project_repositories pr
                    ON pr.id = s.project_repository_id::uuid
                 LEFT JOIN factory_project_source_control_connections c
                    ON c.id = pr.connection_id::uuid
                 WHERE s.session_id = t.id AND s.org_id = $2
                   AND COALESCE(s.factory_project_id, c.factory_project_id)::uuid = $3)))"#,
    )
    .bind(thread_ids)
    .bind(org_id)
    .bind(project_id)
    .fetch_all(&storage.pool)
    .await?;
    let resources = rows
        .into_iter()
        .map(|(thread_id, resource_id, session_id)| (thread_id, (resource_id, session_id)))
        .collect::<std::collections::HashMap<_, _>>();
    let mut runs = Vec::with_capacity(snapshots.len());
    for ActiveRunSnapshot { run_id, thread_id } in snapshots {
        let Some((Some(resource_id), session_id)) = resources.get(&thread_id) else {
            continue;
        };
        let session_id = session_id.as_deref().unwrap_or(&thread_id);
        let visible = super::session_reads::guarded_session_resource_for_request(
            &storage.pool,
            session_id,
            storage.integrations,
            Some(resource_id),
            scope,
        )
        .await?;
        if visible.as_deref() == Some(resource_id.as_str()) {
            runs.push(json!({
                "runId": run_id,
                "resourceId": resource_id,
                "threadId": thread_id,
            }));
        }
    }
    Ok(active_runs_response(runs, truncated))
}

fn active_runs_response(runs: Vec<Value>, truncated: bool) -> Value {
    if truncated {
        json!({"runs":runs,"truncated":true})
    } else {
        json!({"runs":runs})
    }
}

fn controller_not_found(controller_id: &str) -> Value {
    json!({"error":format!("agent controller \"{controller_id}\" not found")})
}

fn plain_route_not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
        "404 Not Found",
    )
        .into_response()
}

fn route_not_found(headers: &HeaderMap) -> Response {
    let mut response = plain_route_not_found();
    crate::units::add_cors(headers, response.headers_mut());
    response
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
            10 => {
                *method == Method::DELETE
                    && segments[6..9] == ["permissions", "grants", "categories"]
            }
            _ => false,
        }
}

pub(super) async fn handle(
    State(_original_state): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<Registry>>,
    Extension(live_runs): Extension<Arc<LiveRunRegistry>>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let segments = path.split('/').collect::<Vec<_>>();
    let scope = request
        .extensions()
        .get::<super::contract::ProjectScope>()
        .cloned();
    if let Some(scope) = scope.as_ref()
        && let Some(session_id) = segments.get(5).copied().filter(|_| {
            segments.get(1) == Some(&"api")
                && segments.get(2) == Some(&"agent-controller")
                && segments.get(4) == Some(&"sessions")
        })
        && !super::session_reads::session_scope_allows(
            &storage.pool,
            &super::hono_decode_component(session_id),
            scope,
            request.extensions().get::<super::contract::ApiPrincipal>()
                .map_or("local", super::contract::ApiPrincipal::user_id),
        )
        .await
        .unwrap_or(false)
    {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Session not found"}),
            request.headers(),
        );
    }
    if request.method() == Method::DELETE
        && let [
            "",
            "api",
            "agent-controller",
            "code",
            "sessions",
            _,
            "threads",
            "",
        ] = segments.as_slice()
    {
        return plain_route_not_found();
    }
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
            storage,
            &registry,
            controller_id,
            session_id,
            request,
            scope.as_ref(),
        )
        .await;
    }
    if matches!(*request.method(), Method::GET | Method::HEAD)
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
            storage,
            &registry,
            controller_id,
            session_id,
            thread_id,
            request,
            scope.as_ref(),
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
        if !super::request_gate::local_request(&request) {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                request.headers(),
            );
        }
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
            scope.as_ref(),
        )
        .await;
    }
    if request.method() == Method::DELETE
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "permissions",
            "grants",
            "categories",
            category,
        ] = segments.as_slice()
    {
        if !super::request_gate::local_request(&request) {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                request.headers(),
            );
        }
        return permissions_write::revoke_grant(
            &storage,
            &registry,
            controller,
            session,
            category,
            request.headers(),
            scope.as_ref(),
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
        return route_not_found(request.headers());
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
        let auth = match super::request_auth::resolve_request_auth(&request) {
            Ok(auth) => auth,
            Err(_) => return native_json(StatusCode::UNAUTHORIZED, json!({"error":"unauthorized"}), request.headers()),
        };
        let principal = request.extensions().get::<super::contract::ApiPrincipal>().cloned();
        if let Some(principal) = principal.as_ref() && let Err(error) = principal.require_user() {
            return error.encode_agent_api();
        }
        let (parts, body) = request.into_parts();
        let parsed = to_bytes(body, BODY_LIMIT)
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        return lifecycle::handle_as(
            &registry,
            &storage,
            controller,
            parsed.as_ref(),
            removed_session_scope,
            &parts.headers,
            scope.as_ref(),
            &auth,
            principal.as_ref(),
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
        return match workspace::try_handle(Some(storage.sessions.workspace_factory()), request)
            .await
        {
            Some(answer) => answer,
            None => native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Not Found"}),
                &axum::http::HeaderMap::new(),
            ),
        };
    }
    if static_route {
        if path == "/api/agent-controller/code/active-runs" {
            return match active_runs_body(&storage, &live_runs, scope.as_ref()).await {
                Ok(body) => native_json(StatusCode::OK, body, request.headers()),
                Err(error) => {
                    tracing::error!(%error, "active controller runs snapshot failed");
                    native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Unable to load active runs"}),
                        request.headers(),
                    )
                }
            };
        }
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
        return route_not_found(request.headers());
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
            return stream::handle(
                &registry,
                &storage,
                controller,
                session,
                request,
                scope.as_ref(),
            )
            .await;
        }
        if *leaf == "om" {
            let live_thread = registry.thread_for(session).await;
            return om_read::handle(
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
                storage,
                &registry,
                controller,
                session,
                request,
                scope.as_ref(),
            )
            .await;
        }
        if *leaf == "active" {
            return active_run::handle(request).await;
        }
        if *leaf == "goal" {
            return goal_view::handle(
                storage,
                &registry,
                controller,
                session,
                request,
                scope.as_ref(),
            )
            .await;
        }
        if *leaf == "resources" {
            let live_thread = registry.thread_for(session).await;
            return resource_view::handle(
                &storage,
                &registry,
                live_thread,
                controller,
                session,
                request,
                scope.as_ref(),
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
        let raw_body = to_bytes(body, steer::BODY_LIMIT).await.ok();
        return steer::handle(
            &storage,
            &registry,
            parts
                .extensions
                .get::<Arc<turn::TurnRuntime>>()
                .map(Arc::as_ref),
            steer::SteerRequest {
                controller_id: controller,
                session_id: session,
                follow_up: *action == "follow-up",
                raw_body: raw_body.as_deref(),
                headers: &parts.headers,
                scope: scope.as_ref(),
            },
        )
        .await;
    }
    let reviewer = super::request_auth::resolve_request_auth(&request).ok().map(|auth| auth.user_id);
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
            parts
                .extensions
                .get::<Arc<turn::TurnRuntime>>()
                .map(Arc::as_ref),
            scope.as_ref(),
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
        let raw_body = match to_bytes(body, BODY_LIMIT).await {
            Ok(bytes) => bytes,
            Err(_) => {
                return native_json(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    json!({"error":"Request body too large"}),
                    &parts.headers,
                );
            }
        };
        return thread_create::handle(
            &registry,
            &storage,
            controller,
            session,
            Some(&raw_body),
            &parts.headers,
            scope.as_ref(),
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
            scope.as_ref(),
            (
                &live_runs,
                parts
                    .extensions
                    .get::<Arc<turn::TurnRuntime>>()
                    .map(Arc::as_ref),
            ),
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
            scope.as_ref(),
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
            scope.as_ref(),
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
            scope.as_ref(),
        )
        .await;
    }
    let parsed_body = raw_body
        .as_ref()
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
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
            scope.as_ref(),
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
            parts
                .extensions
                .get::<Arc<turn::TurnRuntime>>()
                .map(Arc::as_ref),
            &registry,
            &storage,
            controller,
            session,
            route,
            raw_body.as_deref(),
            &parts.headers,
            scope.as_ref(),
            reviewer.as_deref(),
        )
        .await;
    }
    let is_json = json_request(&parts.headers);
    let parsed_body = parsed_body.filter(|_| is_json);
    if let Some(contract) = contract
        && (is_json || !matches!(contract, BodyContract::Object))
    {
        let malformed = match (is_json, raw_body.as_deref(), parsed_body.as_ref()) {
            (true, Some(bytes), None) if !bytes.is_empty() => malformed_body(bytes),
            _ => None,
        };
        if let Some(issues) =
            malformed.or_else(|| validation_failure(contract, parsed_body.as_ref()))
        {
            return invalid_body_response(issues, &parts.headers);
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
            "notifications",
        ] = segments.as_slice()
    {
        return notifications::handle(
            &storage,
            &registry,
            controller,
            session,
            parsed_body.as_ref(),
            &parts.headers,
            scope.as_ref(),
        )
        .await;
    }
    if matches!(parts.method, Method::POST | Method::PUT | Method::DELETE)
        && let [
            "",
            "api",
            "agent-controller",
            controller,
            "sessions",
            session,
            "goal",
        ] = segments.as_slice()
    {
        return goal_view::handle_mutation(
            &storage,
            &registry,
            controller,
            session,
            parts.method,
            parsed_body.as_ref(),
            &parts.headers,
            scope.as_ref(),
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
            "messages",
        ] = segments.as_slice()
        && *controller == "code"
        && let Some(runtime) = parts.extensions.get::<Arc<turn::TurnRuntime>>().cloned()
    {
        let Some((scope, actor)) = scope.as_ref().zip(parts.extensions.get::<super::contract::ApiPrincipal>()) else {
            return native_json(StatusCode::FORBIDDEN, json!({"error":"Project scope required"}), &parts.headers);
        };
        let project = scope.project_id().to_string();
        let identity = lifecycle::TurnIdentity {
            org: scope.org_id(),
            project: &project,
            principal: actor.user_id(),
            ..lifecycle::TurnIdentity::local()
        };
        match runtime
            .ready_for_scoped_session(&registry, &storage, session, identity)
            .await
        {
            Ok(true) => {
                return turn::handle_message(
                    &runtime,
                    &registry,
                    &storage,
                    controller,
                    session,
                    parsed_body.as_ref(),
                    &parts.headers,
                    identity,
                )
                .await;
            }
            Ok(false) | Err(turn::TurnReadinessError::SessionUnavailable) => {}
            Err(turn::TurnReadinessError::ThreadReserved) => {
                return native_json(
                    StatusCode::CONFLICT,
                    json!({"error":RESERVED_QUEUE_THREAD_ERROR}),
                    &parts.headers,
                );
            }
            Err(turn::TurnReadinessError::MissingFleetRoute) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"configured fleet project has no route for this role"}),
                    &parts.headers,
                );
            }
            Err(turn::TurnReadinessError::CustomProviderUnavailable) => {
                return native_json(
                    StatusCode::FORBIDDEN,
                    json!({"error":"custom_provider_unavailable", "message":"No custom provider with this name is configured for this scope."}),
                    &parts.headers,
                );
            }
            Err(turn::TurnReadinessError::ModelUnavailable) => {
                return native_json(
                    StatusCode::FORBIDDEN,
                    json!({"error":"session model unavailable"}),
                    &parts.headers,
                );
            }
            Err(turn::TurnReadinessError::ChatRouteUnavailable(reason)) => {
                return native_json(
                    StatusCode::FORBIDDEN,
                    json!({"error":"unsupported_chat_route", "message":reason}),
                    &parts.headers,
                );
            }
            Err(turn::TurnReadinessError::CredentialUnavailable) => {
                tracing::error!(session = %session, "controller model readiness failed");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"error resolving controller model"}),
                    &parts.headers,
                );
            }
            Err(turn::TurnReadinessError::Internal) => {
                tracing::error!(session = %session, "controller model readiness failed");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"error resolving controller model"}),
                    &parts.headers,
                );
            }
        }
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
                scope.as_ref(),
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
            scope.as_ref(),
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
            scope.as_ref(),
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
mod active_runs_response_tests {
    use super::active_runs_response;
    use serde_json::json;

    #[test]
    fn truncation_is_explicit_without_changing_untruncated_shape() {
        assert_eq!(active_runs_response(vec![], false), json!({"runs":[]}));
        assert_eq!(
            active_runs_response(vec![], true),
            json!({"runs":[],"truncated":true})
        );
    }
}

#[cfg(test)]
mod state_write_replay_tests {}

#[cfg(test)]
#[path = "controller-scoped-handler-tests.rs"]
mod scoped_handler_tests;

#[cfg(test)]
pub(crate) mod test_support {
    use super::{ProjectReads, Registry};
    use scarlett_runtime::stream::session_sse::{SessionSseSubscription, SseView};
    use sqlx::Connection;
    use std::{error::Error, time::Instant};

    pub(in crate::units) async fn has_live_stream(registry: &Registry, session_id: &str) -> bool {
        registry.stream_for(session_id).await.is_some()
    }

    pub(in crate::units) async fn subscribe_controller_stream(
        registry: &Registry,
        storage: &ProjectReads,
        session_id: &str,
    ) -> Result<SessionSseSubscription, Box<dyn Error>> {
        let events = registry
            .open_stream(storage, session_id)
            .await?
            .ok_or("started session stream was unavailable")?;
        Ok(events.subscribe(SseView::Full, Instant::now())?)
    }

    pub(super) async fn ensure_schema() {
        let database_url = std::env::var("DATABASE_URL").unwrap_or_else(|_| {
            "postgres://factory:factory@127.0.0.1:54339/scarlett_test".to_owned()
        });
        let mut connection = sqlx::PgConnection::connect(&database_url)
            .await
            .expect("connect to disposable controller database");
        crate::fresh_schema::ensure_public_schema(&mut connection)
            .await
            .expect("initialize controller test schema");
    }

    pub(super) fn assert_disposable_database_url(expected: &str) {
        assert_eq!(
            std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref(),
            Ok("yes")
        );
        let actual = std::env::var("DATABASE_URL").expect("DATABASE_URL");
        let password_url =
            expected.replacen("postgres://factory@", "postgres://factory:factory@", 1);
        assert!(
            actual == expected || actual == password_url,
            "unexpected test database URL"
        );
    }

    pub(in crate::units) fn registry() -> Registry {
        let (_shutdown, receiver) = tokio::sync::watch::channel(false);
        Registry::new(receiver)
    }

    pub(super) fn storage() -> ProjectReads {
        storage_at("postgres://factory:factory@127.0.0.1:54339/scarlett_test")
    }

    pub(crate) fn storage_at(url: &str) -> ProjectReads {
        let pool = sqlx::PgPool::connect_lazy(url).expect("lazy pool");
        let sandbox_key = crate::units::SandboxEnvKey::from_config(
            "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
        )
        .expect("synthetic key");
        let readiness = crate::units::IntegrationReadiness::new(pool.clone(), sandbox_key.clone());
        ProjectReads {
            split_window: crate::units::SplitWindow::default(),
            pool,
            run_identity: None,
            fleet_config: None,
            integrations: &[],
            session_repository_registered: false,
            version_control_configured: false,
            #[cfg(target_os = "linux")]
            session_workspace_map: None,
            sessions: std::sync::Arc::new(scarlett_runtime::session_runtime::test_registry()),
            native_features: false,
            mcp_configuration: None,
            github_configured: false,
            dispatch_enabled: false,
            sandbox_env_key: sandbox_key,
            cold_model_catalog: false,
            bm25_search: false,
            catalog_state: crate::catalog_environment::CatalogState::Unavailable,
            provider_check_client: Default::default(),
            gitlab: None,
            review_group: None,
            github_webhook_secret: String::new(),
            github_app: None,
            github_endpoint: crate::github_endpoint::GithubEndpoint::default(),
            github_token: None,
            gitlab_webhook_secret: String::new(),
            integrations_readiness: readiness,
            run_slots: scarlett_runtime::dispatcher::slots::SlotsLedger::new(),
            dispatch_limits: scarlett_core::contracts::factory_dispatch_policy::DispatchLimits::new(
                Some(8.0),
                Some(2.0),
            ),
            dispatch_pause: scarlett_runtime::dispatcher::pause::DispatchPause::disabled(),
            vector_store: None,
        }
    }
}
