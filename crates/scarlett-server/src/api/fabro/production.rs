use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::fb14_catalog::registry_catalog;
use super::fb14_credentials::StorageCredentials;
use super::model::{ModelCatalog, ModelOffering};
use super::models::{Caller, CredentialStore};
use super::router as session_router;
use super::sessions::{
    AccessControl, AccessKind, ApiError, ModelDirectory, PgSessionStore, RunDirectory, Scope,
    SessionService, StoreError, TurnEngine, TurnEventSink, TurnFailure, TurnOutcome, TurnRequest,
    TurnRunFuture, TurnRuntimes, Ulid,
};
use crate::units::factory_scarlett_api_agent_controller::{
    ControllerTurnRuntime, FabroTurnOutcome, Registry, abort_fabro_turn, bind_fabro_session,
    dispatch_fabro_turn,
};
use crate::units::parity::principal::ApiPrincipal;
use crate::units::{ProjectReads, SandboxEnvKey, factory_catalog_custom_reads, factory_projects};

pub(super) fn router(
    projects: ProjectReads,
    registry: Arc<Registry>,
    runtime: Arc<ControllerTurnRuntime>,
) -> Router {
    let pool = projects.pool.clone();
    let shared = Arc::new(projects);
    let catalog = registry_catalog();
    let credentials = Arc::new(StorageCredentials::new(
        Arc::clone(&shared),
        Arc::clone(&catalog),
    ));
    let models = Arc::new(SqlCatalog {
        pool: pool.clone(),
        key: shared.sandbox_env_key.clone(),
        hosted: crate::units::factory_custom_providers::hosted_on_platform(),
        catalog: Arc::clone(&catalog),
        credentials: Arc::clone(&credentials),
    });
    let service = SessionService {
        store: PgSessionStore::new(pool.clone()),
        runs: Arc::new(SqlRuns { pool: pool.clone() }),
        models,
        runtimes: Arc::new(TurnRuntimes::new()),
        engine: Arc::new(ControllerTurnEngine {
            registry,
            runtime,
            storage: shared.as_ref().clone(),
        }),
    };
    session_router(service, Arc::new(SqlAccess { pool }))
}

struct SqlAccess {
    pool: PgPool,
}

#[async_trait::async_trait]
impl AccessControl for SqlAccess {
    async fn authorize(&self, request: &Request, kind: AccessKind) -> Result<Scope, ApiError> {
        let principal = match request.extensions().get::<ApiPrincipal>() {
            Some(principal) => principal.clone(),
            None => ApiPrincipal::resolve(&self.pool, request, jiff::Timestamp::now())
                .await
                .map_err(principal_error)?,
        };
        let project = request
            .headers()
            .get("x-scarlett-project")
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ApiError::bad_request("x-scarlett-project header is required"))?;
        let project_id = uuid::Uuid::parse_str(project)
            .map_err(|_| ApiError::not_found("Project not found."))?;
        authorize_principal(&principal, project_id, kind)?;
        let found = factory_projects::get(&self.pool, principal.org_id(), project)
            .await
            .map_err(|error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .is_some();
        if !found {
            return Err(ApiError::not_found("Project not found."));
        }
        Ok(Scope::for_user(
            principal.org_id(),
            project,
            principal.user_id(),
        ))
    }
}

fn principal_error(error: crate::units::parity::ApiError) -> ApiError {
    ApiError::new(error.status(), error.to_string())
}

fn authorize_principal(
    principal: &ApiPrincipal,
    project_id: uuid::Uuid,
    kind: AccessKind,
) -> Result<(), ApiError> {
    if !principal.allows_project(project_id) {
        return Err(ApiError::not_found("Project not found."));
    }
    if kind == AccessKind::RunManagement {
        principal.require_user().map_err(principal_error)?;
    }
    Ok(())
}

struct SqlRuns {
    pool: PgPool,
}

#[async_trait::async_trait]
impl RunDirectory for SqlRuns {
    async fn contains(&self, scope: &Scope, run_id: &Ulid) -> Result<bool, StoreError> {
        let run = run_id
            .as_str()
            .parse::<ulid::Ulid>()
            .map_err(|error| StoreError::Persistence(error.to_string()))?;
        let run_scope = scarlett_runtime::api_runs::Scope::new(
            scope.org_id.as_ref(),
            scope.project_id.as_ref(),
        )
        .map_err(|error| StoreError::Persistence(error.to_string()))?;
        match scarlett_runtime::api_runs::run_exists(
            &self.pool,
            &run_scope,
            scarlett_runtime::api_runs::ulid_to_uuid(run),
        )
        .await
        {
            Ok(exists) => Ok(exists),
            Err(scarlett_runtime::api_runs::ApiRunError::NotFound) => Ok(false),
            Err(error) => Err(StoreError::Persistence(error.to_string())),
        }
    }
}

struct SqlCatalog {
    pool: PgPool,
    key: SandboxEnvKey,
    hosted: bool,
    catalog: Arc<super::models::Catalog>,
    credentials: Arc<StorageCredentials>,
}

#[async_trait::async_trait]
impl ModelDirectory for SqlCatalog {
    async fn resolve(&self, scope: &Scope) -> Result<(ModelCatalog, HashSet<String>), ApiError> {
        let caller = Caller {
            org_id: scope.org_id.to_string(),
            user_id: scope.user_id.to_string(),
            project_id: scope.project_id.to_string(),
        };
        let configured = self
            .credentials
            .configured(&caller)
            .await
            .map_err(|error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error))?;
        let mut eligible = configured
            .iter()
            .filter(|credential| credential.issue.is_none())
            .map(|credential| credential.provider.clone())
            .collect::<HashSet<_>>();
        let custom = factory_catalog_custom_reads::list_initialized(
            &self.pool,
            factory_catalog_custom_reads::ReadScope::Both {
                org_id: scope.org_id.as_ref(),
                user_id: scope.user_id.as_ref(),
            },
            self.hosted,
            &self.key,
        )
        .await
        .map_err(|error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.message()))?;
        let mut offerings = Vec::new();
        for provider in &self.catalog.providers {
            if !provider.enabled || !provider.listed {
                continue;
            }
            for (index, model) in provider.models.iter().enumerate() {
                offerings.push(ModelOffering {
                    provider: provider.id.clone(),
                    model: model.id.clone(),
                    aliases: model.aliases.clone(),
                    api_model: None,
                    priority: provider
                        .priority
                        .saturating_add(i32::try_from(index).unwrap_or(i32::MAX)),
                    default: provider.default_model.as_deref() == Some(model.id.as_str()),
                    enabled: true,
                });
            }
        }
        for provider in custom {
            if provider.has_api_key() && provider.is_callable() {
                eligible.insert(provider.id.clone());
            }
            for (index, model) in provider.models.iter().enumerate() {
                let Some(model) = model.as_str() else {
                    continue;
                };
                offerings.push(ModelOffering {
                    provider: provider.id.clone(),
                    model: model.to_owned(),
                    aliases: Vec::new(),
                    api_model: None,
                    priority: i32::try_from(offerings.len()).unwrap_or(i32::MAX),
                    default: index == 0,
                    enabled: true,
                });
            }
        }
        let project = factory_projects::get(&self.pool, &caller.org_id, &caller.project_id)
            .await
            .map_err(|error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .ok_or_else(|| ApiError::not_found("Project not found."))?;
        if let Some(default) = project
            .get("project")
            .and_then(|project| project.get("defaultModelId"))
            .and_then(Value::as_str)
        {
            for offering in &mut offerings {
                offering.default = offering.model == default
                    || format!("{}/{}", offering.provider, offering.model) == default;
            }
        }
        Ok((
            ModelCatalog {
                offerings,
                provider_aliases: self
                    .catalog
                    .providers
                    .iter()
                    .flat_map(|provider| {
                        provider
                            .aliases
                            .iter()
                            .map(|alias| (alias.clone(), provider.id.clone()))
                            .collect::<Vec<_>>()
                    })
                    .collect(),
            },
            eligible,
        ))
    }
}

struct ControllerTurnEngine {
    registry: Arc<Registry>,
    runtime: Arc<ControllerTurnRuntime>,
    storage: ProjectReads,
}

impl TurnEngine for ControllerTurnEngine {
    fn run(
        &self,
        request: TurnRequest,
        events: TurnEventSink,
        cancel: tokio_util::sync::CancellationToken,
    ) -> TurnRunFuture {
        let registry = self.registry.clone();
        let runtime = self.runtime.clone();
        let storage = self.storage.clone();
        Box::pin(async move {
            run_controller_turn(request, events, cancel, registry, runtime, storage).await
        })
    }
}

async fn run_controller_turn(
    request: TurnRequest,
    events: TurnEventSink,
    cancel: tokio_util::sync::CancellationToken,
    registry: Arc<Registry>,
    runtime: Arc<ControllerTurnRuntime>,
    storage: ProjectReads,
) -> TurnOutcome {
    if cancel.is_cancelled() {
        return TurnOutcome::Interrupted;
    }
    let (Some(provider), Some(model)) = (request.provider.as_deref(), request.model.as_deref())
    else {
        return failed_turn("Fabro session has no selected model".to_owned(), None);
    };
    if let Err(error) = bind_fabro_session(
        &storage.pool,
        &request.scope.org_id,
        &request.scope.user_id,
        &request.scope.project_id,
        request.session_id.as_str(),
        provider,
        model,
    )
    .await
    {
        return failed_turn(error.to_string(), None);
    }
    let turn_id = request.turn_id.as_str();
    let handle = match dispatch_fabro_turn(
        &runtime,
        &registry,
        &storage,
        &request.scope.org_id,
        &request.scope.user_id,
        &request.scope.project_id,
        request.session_id.as_str(),
        turn_id,
        &request.input,
    )
    .await
    {
        Ok(handle) => handle,
        Err(error) => return failed_turn(error.to_string(), None),
    };
    let scope = request.scope;
    let event_turn_id = turn_id.to_owned();
    drive_controller_turn(
        handle,
        events,
        cancel,
        runtime,
        storage,
        scope,
        event_turn_id,
    )
    .await
}

async fn drive_controller_turn(
    handle: crate::units::factory_scarlett_api_agent_controller::FabroTurnHandle,
    events: TurnEventSink,
    cancel: tokio_util::sync::CancellationToken,
    runtime: Arc<ControllerTurnRuntime>,
    storage: ProjectReads,
    scope: Scope,
    turn_id: String,
) -> TurnOutcome {
    let crate::units::factory_scarlett_api_agent_controller::FabroTurnHandle {
        run_id,
        session_id,
        events: mut receiver,
        outcome,
    } = handle;
    let mut outcome = Box::pin(outcome);
    let mut translator = EventTranslator::new(turn_id);
    let mut terminal = None;
    let mut failure = None;
    let mut stopping = false;
    loop {
        tokio::select! {
            result = &mut outcome => {
                terminal = Some(result);
                break;
            }
            event = receiver.recv() => {
                match event {
                    Ok(event) => {
                        if let Err(error) = translator.apply(event, &events).await {
                            abort_controller_turn(&runtime, &storage, &scope, &session_id, &run_id).await;
                            return TurnOutcome::Failed(error);
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        abort_controller_turn(&runtime, &storage, &scope, &session_id, &run_id).await;
                        return TurnOutcome::Failed(turn_failure(
                            "Controller event stream lagged".to_owned(),
                            translator.output.clone(),
                        ));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        failure = Some(turn_failure("Controller event stream closed before its outcome".to_owned(), translator.output.clone()));
                        break;
                    }
                }
            }
            _ = cancel.cancelled(), if !stopping => {
                stopping = true;
                abort_controller_turn(&runtime, &storage, &scope, &session_id, &run_id).await;
            }
        }
    }
    if failure.is_none() {
        loop {
            match receiver.try_recv() {
                Ok(event) => {
                    if let Err(error) = translator.apply(event, &events).await {
                        failure = Some(error);
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Empty)
                | Err(tokio::sync::broadcast::error::TryRecvError::Closed)
                | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => break,
            }
        }
    }
    if let Some(failure) = failure {
        return TurnOutcome::Failed(failure);
    }
    match terminal {
        Some(Ok(FabroTurnOutcome::Succeeded)) => TurnOutcome::Succeeded {
            output: translator.output,
        },
        Some(Ok(FabroTurnOutcome::Cancelled)) => TurnOutcome::Interrupted,
        Some(Ok(FabroTurnOutcome::Failed(error))) => {
            TurnOutcome::Failed(turn_failure(error, translator.output))
        }
        Some(Err(error)) => TurnOutcome::Failed(turn_failure(
            format!("Controller outcome unavailable: {error}"),
            translator.output,
        )),
        None => TurnOutcome::Failed(turn_failure(
            "Controller event stream closed before its outcome".to_owned(),
            translator.output,
        )),
    }
}

async fn abort_controller_turn(
    runtime: &ControllerTurnRuntime,
    storage: &ProjectReads,
    scope: &Scope,
    session_id: &str,
    run_id: &str,
) {
    let _ = abort_fabro_turn(
        runtime,
        storage,
        &scope.org_id,
        &scope.user_id,
        &scope.project_id,
        session_id,
        run_id,
    )
    .await;
}

fn turn_failure(error: String, output: Option<String>) -> TurnFailure {
    let code = if error.contains("denied") || error.contains("not allowed") {
        "tool_denied"
    } else {
        "agent_error"
    };
    TurnFailure {
        error,
        output,
        code,
        retryable: false,
    }
}

fn failed_turn(error: String, output: Option<String>) -> TurnOutcome {
    TurnOutcome::Failed(turn_failure(error, output))
}

struct AssistantMessage {
    text: String,
    model: Option<String>,
    usage: Value,
}

struct ToolCall {
    name: String,
    started: bool,
}

struct EventTranslator {
    turn_id: String,
    messages: HashMap<String, AssistantMessage>,
    tools: HashMap<String, ToolCall>,
    current_message: Option<String>,
    pending_usage: Option<Value>,
    output: Option<String>,
}

impl EventTranslator {
    fn new(turn_id: String) -> Self {
        Self {
            turn_id,
            messages: HashMap::new(),
            tools: HashMap::new(),
            current_message: None,
            pending_usage: None,
            output: None,
        }
    }

    async fn apply(&mut self, event: Value, sink: &TurnEventSink) -> Result<(), TurnFailure> {
        match event["type"].as_str() {
            Some("message_start") if event["message"]["role"] == "assistant" => {
                self.start_message(&event)?;
            }
            Some("message_update") if event["event"]["type"] == "text-delta" => {
                let id = required_str(&event, "id")?;
                let delta = required_str(&event["event"], "delta")?;
                let message = self.messages.get_mut(id).ok_or_else(|| {
                    turn_failure(
                        format!("Text delta for unknown assistant message {id}"),
                        None,
                    )
                })?;
                message.text.push_str(delta);
                self.current_message = Some(id.to_owned());
                self.emit(
                    sink,
                    "run.session.assistant_delta",
                    json!({"turn_id":self.turn_id,"delta":delta}),
                )
                .await?;
            }
            Some("message_end") => {
                let id = required_str(&event, "id")?;
                if let Some(message) = self.messages.remove(id) {
                    self.output = Some(message.text.clone());
                    self.emit(
                        sink,
                        "run.session.assistant_message",
                        json!({"turn_id":self.turn_id,"text":message.text,"model":message.model,"usage":message.usage}),
                    )
                    .await?;
                    if self.current_message.as_deref() == Some(id) {
                        self.current_message = None;
                    }
                }
            }
            Some("usage") => {
                let usage = event["usage"].clone();
                if let Some(id) = self.current_message.as_deref()
                    && let Some(message) = self.messages.get_mut(id)
                {
                    message.usage = usage;
                } else {
                    self.pending_usage = Some(usage);
                }
            }
            Some("tool_input_start") => {
                let id = required_str(&event, "toolCallId")?.to_owned();
                let name = required_str(&event, "toolName")?.to_owned();
                self.tools.insert(
                    id,
                    ToolCall {
                        name,
                        started: false,
                    },
                );
            }
            Some("tool_input_delta") => {
                let id = required_str(&event, "toolCallId")?;
                required_str(&event, "argsTextDelta")?;
                if !self.tools.contains_key(id) {
                    return Err(turn_failure(
                        format!("Tool arguments for unknown call {id}"),
                        None,
                    ));
                }
            }
            Some("tool_input_end") => {
                let id = required_str(&event, "toolCallId")?;
                if !self.tools.contains_key(id) {
                    return Err(turn_failure(
                        format!("Tool input ended for unknown call {id}"),
                        None,
                    ));
                }
            }
            Some("tool_start") => {
                let id = required_str(&event, "toolCallId")?;
                let name = required_str(&event, "toolName")?.to_owned();
                let call = self.tools.entry(id.to_owned()).or_insert_with(|| ToolCall {
                    name: name.clone(),
                    started: false,
                });
                call.name = name;
                if !call.started {
                    let arguments = event["args"].clone();
                    self.start_tool(sink, id, arguments).await?;
                }
            }
            Some("tool_end") => {
                let id = required_str(&event, "toolCallId")?;
                let call = self.tools.remove(id).ok_or_else(|| {
                    turn_failure(format!("Tool result for unknown call {id}"), None)
                })?;
                if !call.started {
                    return Err(turn_failure(
                        format!("Tool result arrived before call {id} started"),
                        None,
                    ));
                }
                self.emit(
                    sink,
                    "run.session.tool_call.completed",
                    json!({"turn_id":self.turn_id,"tool_name":call.name,"tool_call_id":id,"output":event["result"],"is_error":event["isError"].as_bool().unwrap_or(false)}),
                )
                .await?;
            }
            _ => {}
        }
        Ok(())
    }

    fn start_message(&mut self, event: &Value) -> Result<(), TurnFailure> {
        let message = &event["message"];
        let id = required_str(message, "id")?.to_owned();
        if self.messages.contains_key(&id) {
            return Err(turn_failure(
                format!("Duplicate assistant message {id}"),
                None,
            ));
        }
        let text = message["content"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| part["type"] == "text")
            .filter_map(|part| part["text"].as_str())
            .collect();
        self.messages.insert(
            id.clone(),
            AssistantMessage {
                text,
                model: message["content"]["metadata"]["modelId"]
                    .as_str()
                    .map(str::to_owned),
                usage: self.pending_usage.take().unwrap_or(Value::Null),
            },
        );
        self.current_message = Some(id);
        Ok(())
    }

    async fn start_tool(
        &mut self,
        sink: &TurnEventSink,
        id: &str,
        arguments: Value,
    ) -> Result<(), TurnFailure> {
        let call = self
            .tools
            .get_mut(id)
            .ok_or_else(|| turn_failure(format!("Tool start for unknown call {id}"), None))?;
        call.started = true;
        let name = call.name.clone();
        self.emit(
            sink,
            "run.session.tool_call.started",
            json!({"turn_id":self.turn_id,"tool_name":name,"tool_call_id":id,"arguments":arguments}),
        )
        .await
    }

    async fn emit(
        &self,
        sink: &TurnEventSink,
        name: &'static str,
        properties: Value,
    ) -> Result<(), TurnFailure> {
        (sink)(name, properties)
            .await
            .map(|_| ())
            .map_err(|error| turn_failure(error, self.output.clone()))
    }
}

fn required_str<'a>(value: &'a Value, field: &str) -> Result<&'a str, TurnFailure> {
    value[field].as_str().ok_or_else(|| {
        turn_failure(
            format!("Controller event is missing string field {field}"),
            None,
        )
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};

    use super::EventTranslator;
    use crate::units::fabro::sessions::{SessionEvent, TurnEventSink, Ulid};

    fn recording_sink() -> (TurnEventSink, Arc<Mutex<Vec<(String, Value)>>>) {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let output = recorded.clone();
        let sink: TurnEventSink = Arc::new(move |name: &'static str, properties: Value| {
            let output = output.clone();
            Box::pin(async move {
                output
                    .lock()
                    .map_err(|_| "sink poisoned".to_owned())?
                    .push((name.to_owned(), properties.clone()));
                Ok(SessionEvent {
                    seq: 1,
                    session_id: Ulid::new(),
                    run_id: Ulid::new(),
                    ts: jiff::Timestamp::UNIX_EPOCH,
                    event: name.to_owned(),
                    properties,
                })
            })
        });
        (sink, recorded)
    }

    fn message_start() -> Value {
        json!({"type":"message_start","message":{"id":"message-1","role":"assistant","content":{"parts":[],"metadata":{"modelId":"model-1","provider":"provider-1"}}}})
    }

    #[tokio::test]
    async fn translates_assistant_and_tool_stream_in_order() {
        let (sink, recorded) = recording_sink();
        let mut translator = EventTranslator::new("turn-1".to_owned());
        for event in [
            message_start(),
            json!({"type":"message_update","id":"message-1","event":{"type":"text-delta","delta":"Hello"}}),
            json!({"type":"usage","usage":{"input":3,"output":2}}),
            json!({"type":"message_end","id":"message-1"}),
            json!({"type":"tool_input_start","toolCallId":"call-1","toolName":"view"}),
            json!({"type":"tool_input_delta","toolCallId":"call-1","argsTextDelta":"{\"path\":"}),
            json!({"type":"tool_input_delta","toolCallId":"call-1","argsTextDelta":"\"a.rs\"}"}),
            json!({"type":"tool_input_end","toolCallId":"call-1"}),
            json!({"type":"tool_start","toolCallId":"call-1","toolName":"view","args":{"path":"a.rs"}}),
            json!({"type":"tool_end","toolCallId":"call-1","result":{"content":"ok"},"isError":false}),
        ] {
            translator.apply(event, &sink).await.unwrap();
        }
        let events = recorded.lock().unwrap();
        let names: Vec<_> = events.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "run.session.assistant_delta",
                "run.session.assistant_message",
                "run.session.tool_call.started",
                "run.session.tool_call.completed",
            ]
        );
        assert_eq!(events[1].1["text"], "Hello");
        assert_eq!(events[1].1["model"], "model-1");
        assert_eq!(events[1].1["usage"], json!({"input":3,"output":2}));
        assert_eq!(events[2].1["arguments"], json!({"path":"a.rs"}));
        assert_eq!(events[3].1["output"], json!({"content":"ok"}));
        assert_eq!(translator.output.as_deref(), Some("Hello"));
    }

    #[tokio::test]
    async fn tool_start_uses_native_arguments_after_malformed_stream_input() {
        let (sink, recorded) = recording_sink();
        let mut translator = EventTranslator::new("turn-1".to_owned());
        for event in [
            json!({"type":"tool_input_start","toolCallId":"call-1","toolName":"view"}),
            json!({"type":"tool_input_delta","toolCallId":"call-1","argsTextDelta":"not-json"}),
            json!({"type":"tool_input_end","toolCallId":"call-1"}),
            json!({"type":"tool_start","toolCallId":"call-1","toolName":"view","args":{}}),
        ] {
            translator.apply(event, &sink).await.unwrap();
        }
        let events = recorded.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, "run.session.tool_call.started");
        assert_eq!(events[0].1["arguments"], json!({}));
    }

    #[tokio::test]
    async fn sink_failure_is_returned_to_turn_driver() {
        let sink: TurnEventSink =
            Arc::new(|_, _| Box::pin(async { Err("store unavailable".to_owned()) }));
        let mut translator = EventTranslator::new("turn-1".to_owned());
        translator.apply(message_start(), &sink).await.unwrap();
        let failure = translator.apply(json!({"type":"message_update","id":"message-1","event":{"type":"text-delta","delta":"Hello"}}), &sink).await.unwrap_err();
        assert_eq!(failure.error, "store unavailable");
    }
}
