use super::{
    AGENT_BODY_LIMIT, Extension, HeaderMap, Method, Path, ProjectReads, REGISTRY_SNAPSHOT, Request,
    RequestAuth, Response, StatusCode, StoredScope, Value, agent_detail, browser, create_workflow,
    direct_inbox, request_gate, scarlett_task_tools, json, json_type_name,
    malformed_json, native_json, not_found, registry, resolve_request_auth, root_not_expected,
    root_not_object, route_gate_failure, save_workflow, serialized_read, snapshot_unavailable,
    workflow_management,
};

#[cfg(target_os = "linux")]
use super::workspace_reads;

use scarlett_runtime::knowledge_context::KnowledgeExecutionContext;

pub(in crate::units) fn listing_name(tool_id: &str) -> Option<&'static str> {
    [
        "list-available-agents",
        "list-available-tools",
        "list-available-workflows",
        "list-available-classifiers",
    ]
    .into_iter()
    .find(|name| *name == tool_id)
}

pub(in crate::units) async fn execute_tool(
    Extension(storage): Extension<ProjectReads>,
    Path(tool_id): Path<String>,
    request: Request,
) -> Response {
    let Ok(auth) = resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    };
    if request.method() != Method::POST {
        return request_gate::not_found(&request);
    }
    #[cfg(target_os = "linux")]
    if matches!(
        tool_id.as_str(),
        "view" | "file_stat" | "find_files" | "search_content"
    ) {
        return workspace_reads::execute(&storage, &tool_id, request).await;
    }
    let scope = if matches!(
        tool_id.as_str(),
        "save-workflow" | "list-available-workflows" | "list-available-classifiers" | "run-workflow" | "query-vectors" | "retrieve-graph"
    ) {
        match StoredScope::resolve_for(&request, &storage.pool).await {
            Ok(scope) => Some(scope),
            Err(response) => return response,
        }
    } else {
        None
    };
    let extensions = request.extensions().clone();
    let (data, headers, context) = match read_tool_call(request).await {
        Ok(call) => call,
        Err(response) => return response,
    };
    if let Some(scope) = scope.as_ref().filter(|_| tool_id == "run-workflow") {
        let services = crate::units::workflows::dynamic::Services {
            storage: &storage,
            extensions: &extensions,
            headers: &headers,
        };
        return workflow_management::run(&services, scope, data, context).await;
    }
    dispatch_tool(
        &tool_id,
        &data,
        &headers,
        &storage,
        &auth,
        None,
        scope.as_ref(),
    )
    .await
}

pub(super) async fn read_tool_call(
    request: Request,
) -> Result<(Value, HeaderMap, Option<Value>), Response> {
    let (parts, body) = request.into_parts();
    let bytes = match axum::body::to_bytes(body, 1_048_576).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return Err(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "body", "message": "Invalid request body"}]}),
                &parts.headers,
            ));
        }
    };
    let (data, context) = tool_data(&bytes, &parts.headers)?;
    Ok((data, parts.headers, context))
}

fn parse_tool_body(
    bytes: &[u8],
    headers: &HeaderMap,
) -> Result<serde_json::Map<String, Value>, Response> {
    if bytes.is_empty() {
        return Err(root_not_expected("undefined", headers));
    }
    let payload = serde_json::from_slice::<Value>(bytes)
        .map_err(|error| malformed_json(bytes, &error, headers))?;
    match payload {
        Value::Object(object) => Ok(object),
        other => Err(root_not_object(&other, headers)),
    }
}

fn tool_data(bytes: &[u8], headers: &HeaderMap) -> Result<(Value, Option<Value>), Response> {
    let mut object = parse_tool_body(bytes, headers)?;
    let data = object.remove("data").ok_or_else(|| {
        native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "data", "message": "data is required"}]}),
            headers,
        )
    })?;
    if data.is_null()
        || data.as_bool() == Some(false)
        || data.as_str() == Some("")
        || data.as_f64() == Some(0.0)
    {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Argument \"data\" is required"}),
            headers,
        ));
    }
    let context = object.remove("requestContext");
    if let Some(value) = &context
        && !value.is_object()
    {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "requestContext", "message": "Invalid input: expected record"}]}),
            headers,
        ));
    }
    Ok((data, context))
}

async fn dispatch_tool(
    tool_id: &str,
    data: &Value,
    headers: &HeaderMap,
    storage: &ProjectReads,
    auth: &RequestAuth,
    agent_id: Option<&str>,
    scope: Option<&StoredScope>,
) -> Response {
    if tool_id == super::document_tool::ID {
        let (status, body) = super::document_tool::execute(data);
        return native_json(status, body, headers);
    }
    if tool_id == super::script_tool::ID {
        let (status, body) = super::script_tool::execute(data).await;
        return native_json(status, body, headers);
    }
    if matches!(tool_id, "query-vectors" | "retrieve-graph") {
        return super::vector_tool::execute(storage, scope, headers, data, tool_id == "retrieve-graph").await;
    }
    if tool_id == "notification-inbox" {
        return direct_inbox::execute(storage, auth, agent_id, data, headers).await;
    }
    if builder_name(tool_id).is_some() {
        let (status, body) = builder_call(tool_id, data, &storage.pool, scope).await;
        return native_json(status, body, headers);
    }
    if let Some(task_tool) = scarlett_task_tools::TaskTool::parse(tool_id) {
        return crate::units::native_raw_json(StatusCode::OK, task_tool.http_answer(data), headers);
    }
    if REGISTRY_SNAPSHOT["toolDetails"].get(tool_id).is_none() {
        return native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error":"native_route_unavailable"}),
            headers,
        );
    }
    native_json(
        StatusCode::NOT_IMPLEMENTED,
        json!({"error": "native_route_unavailable"}),
        headers,
    )
}

pub(in crate::units) fn builder_name(tool_id: &str) -> Option<&'static str> {
    match tool_id {
        "save-workflow" => Some("save-workflow"),
        _ => listing_name(tool_id),
    }
}

async fn builder_call(
    name: &str,
    data: &Value,
    pool: &sqlx::PgPool,
    scope: Option<&StoredScope>,
) -> (StatusCode, Value) {
    match name {
        "save-workflow" => match scope {
            Some(scope) => save_workflow::execute(data, pool, scope).await,
            None => (
                StatusCode::FORBIDDEN,
                json!({"error":"project scope required"}),
            ),
        },
        "list-available-workflows" => match scope {
            Some(scope) => {
                let result =
                    crate::units::workflow_live_catalog::builder_listing(pool, scope).await;
                match result {
                    Ok(value) => (StatusCode::OK, value),
                    Err(cause) => {
                        tracing::error!(%cause, "workflow tool discovery failed");
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            json!({"error":"Error getting workflows"}),
                        )
                    }
                }
            }
            None => (
                StatusCode::FORBIDDEN,
                json!({"error":"project scope required"}),
            ),
        },
        "list-available-classifiers" => match scope {
            Some(scope) => match crate::units::run_api::classifiers::list(pool, scope.org_id(), scope.project_id()).await {
                Ok(classifiers) => (StatusCode::OK, json!({"classifiers": classifiers})),
                Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "Classifier storage unavailable"})),
            },
            None => (StatusCode::FORBIDDEN, json!({"error":"project scope required"})),
        },
        _ => match tool_listing(name) {
            Some(value) => (StatusCode::OK, value),
            None => (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Listing snapshot is missing this tool"}),
            ),
        },
    }
}

pub(in crate::units) struct BuilderStore {
    pub pool: sqlx::PgPool,
    pub browser: Option<browser::Tools>,
    pub scope: Option<StoredScope>,
}

pub(in crate::units) struct BuilderResolver<'a> {
    pub registered: &'a [&'a str],
    pub builder: &'a BuilderStore,
    pub approval: Option<&'a crate::units::agent_generate::approval::Gate>,
    pub task_tools: bool,
    pub task_thread: Option<&'a str>,
    pub task_scope: Option<&'a scarlett_runtime::pg::memory_api::MemoryScope>,
    pub task_read_only: bool,
    pub knowledge: &'a KnowledgeExecutionContext,
}

impl scarlett_runtime::turn::responses_tool_loop::Resolver for BuilderResolver<'_> {
    fn first_round(&self) -> usize {
        self.approval.map_or(1, |gate| gate.round)
    }

    fn decision(
        &self,
        round: usize,
        id: &str,
        name: &str,
    ) -> scarlett_runtime::turn::responses_tool_loop::Decision<'_> {
        self.approval.map_or(
            scarlett_runtime::turn::responses_tool_loop::Decision::Execute,
            |gate| gate.decision(round, id, name),
        )
    }

    async fn resolve_for_call(
        &self,
        round: usize,
        call_id: &str,
        name: &str,
        arguments: &str,
    ) -> scarlett_runtime::turn::responses_tool_loop::Resolution {
        use scarlett_runtime::turn::responses_tool_loop::Resolution;

        let Some(gate) = self.approval else {
            return self.resolve(name, arguments).await;
        };
        if let Some(result) = gate.executed_result(round, call_id, name) {
            return Ok(Some(result));
        }
        if let Some(verdict) = gate.call_decision(round, call_id, name) {
            return match verdict {
                Ok(()) => {
                    gate.start_tool().await.map_err(|error| {
                        scarlett_runtime::turn::FactoryError::new(format!(
                            "Could not start approved tool: {error}"
                        ))
                    })?;
                    let result = match self.resolve(name, arguments).await {
                        Ok(Some(result)) => result,
                        Ok(None) => return Ok(None),
                        Err(error) => return Err(error),
                    };
                    gate.persist_executed(round, call_id, name, &result)
                        .await
                        .map_err(|error| {
                            scarlett_runtime::turn::FactoryError::new(format!(
                                "Could not persist approved tool result: {error}"
                            ))
                        })?;
                    Ok(Some(result))
                }
                Err(reason) => Ok(Some(Err(reason))),
            };
        }
        gate.start_tool().await.map_err(|error| {
            scarlett_runtime::turn::FactoryError::new(format!(
                "Could not start a tool of a resumed run: {error}"
            ))
        })?;
        let result: Resolution = self.resolve(name, arguments).await;
        result
    }

    async fn resolve(
        &self,
        name: &str,
        arguments: &str,
    ) -> scarlett_runtime::turn::responses_tool_loop::Resolution {
        if !self.registered.contains(&name) {
            return Ok(None);
        }
        if self.task_tools
            && let Some(tool) = crate::units::scarlett_task_tools::TaskTool::parse(name)
        {
            let Ok(args) = serde_json::from_str::<Value>(arguments) else {
                return Ok(Some(Err("Invalid JSON tool arguments".to_owned())));
            };
            if let Some(error) = tool.validation_error(&args) {
                return Ok(Some(Err(error["message"]
                    .as_str()
                    .unwrap_or("Invalid tool arguments")
                    .to_owned())));
            }
            if self.task_read_only
                && !matches!(
                    tool,
                    crate::units::scarlett_task_tools::TaskTool::Check
                )
            {
                return Ok(Some(Err("Task memory is read-only".to_owned())));
            }
            let result = if let (Some(thread), Some(scope)) = (self.task_thread, self.task_scope) {
                crate::units::scarlett_task_store::answer(
                    &self.builder.pool,
                    scope,
                    thread,
                    tool,
                    &args,
                )
                .await
            } else {
                serde_json::from_str(&tool.http_answer(&args)).map_err(|error| {
                    scarlett_runtime::turn::FactoryError::new(format!(
                        "Invalid task tool result: {error}"
                    ))
                })?
            };
            return Ok(Some(if result["isError"] == true {
                Err(result["content"]
                    .as_str()
                    .unwrap_or("Task tool failed")
                    .to_owned())
            } else {
                Ok(result)
            }));
        }
        let Ok(args) = serde_json::from_str::<Value>(arguments) else {
            return Ok(Some(Err("Invalid JSON tool arguments".to_owned())));
        };
        if crate::units::factory_knowledge_tools::is_write_tool(name) {
            if self.knowledge.instance_key.is_empty() {
                return Ok(Some(Err(
                    "Knowledge tools are not bound to this agent run.".to_owned(),
                )));
            }
            return Ok(Some(
                crate::units::factory_knowledge_tools::execute(
                    &self.builder.pool,
                    self.knowledge,
                    name,
                    &args,
                )
                .await
                .map_err(|error| error.0),
            ));
        }
        if name == super::script_tool::ID {
            let (status, body) = super::script_tool::execute(&args).await;
            return Ok(Some(if status.is_success() { Ok(body) } else { Err(body.to_string()) }));
        }
        if builder_name(name).is_none() && browser::tool_name(name).is_none() {
            return Err(scarlett_runtime::turn::FactoryError::new(
                "No handler for this registered tool",
            ));
        }
        Ok(Some(self.builder.call(name, &args).await))
    }
}

impl BuilderStore {
    pub(in crate::units) async fn call(&self, name: &str, args: &Value) -> Result<Value, String> {
        if let Some(tools) = &self.browser
            && browser::tool_name(name).is_some()
        {
            return tools.call(name, args).await;
        }
        let (status, body) = builder_call(name, args, &self.pool, self.scope.as_ref()).await;
        if status.is_success() {
            Ok(body)
        } else {
            Err(body.to_string())
        }
    }
}

fn tool_listing(tool_id: &str) -> Option<Value> {
    match tool_id {
        "list-available-agents" => Some(json!({"agents":available_agents()})),

        "list-available-tools" => {
            let tools = registry()["tools"].as_object()?.values().map(|tool| {
                let schema: Value = serde_json::from_str(tool["inputSchema"].as_str()?).ok()?;
                Some(json!({"id":tool["id"],"description":tool["description"],"inputSchema":schema["json"]}))
            }).collect::<Option<Vec<_>>>()?;
            Some(json!({"tools":tools}))
        }
        _ => None,
    }
}

fn available_agents() -> Vec<Value> {
    let snapshot = registry();
    snapshot
        .get("agents")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(id, _)| id.as_str() != "workflow-builder")
        .map(|(id, _)| {
            json!({
                "id": id,
                "outputShape": "Default: { text: string }. An entry-level outputSchema produces that schema instead."
            })
        })
        .collect()
}

pub(in crate::units) async fn list_tools(request: Request) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let Some(tools) = registry().get("tools").cloned() else {
        return snapshot_unavailable(&request);
    };
    native_json(StatusCode::OK, tools, request.headers())
}

pub(in crate::units) async fn get_tool(Path(tool_id): Path<String>, request: Request) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let registry = registry();
    let Some(tool) = registry
        .get("toolDetails")
        .and_then(|tools| tools.get(&tool_id))
        .cloned()
    else {
        return not_found("Tool not found".to_owned(), &request);
    };
    native_json(StatusCode::OK, tool, request.headers())
}

pub(in crate::units) async fn get_agent_tool(
    Extension(storage): Extension<ProjectReads>,
    Path((agent_id, tool_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let scope = match StoredScope::require(request.extensions(), request.headers()) {
        Ok(scope) => scope,
        Err(refused) => return *refused,
    };
    let auth = resolve_request_auth(&request).ok();
    let agent = match agent_detail(&storage, &scope, &agent_id, &serde_json::Map::new()).await {
        Ok(Some(agent)) => agent,
        Ok(None) => return not_found(format!("Agent with id {agent_id} not found"), &request),
        Err(_) => return snapshot_unavailable(&request),
    };
    if let Some(tool) = browser::definition(request.extensions(), &agent_id, &tool_id) {
        return native_json(StatusCode::OK, tool, request.headers());
    }
    if browser::enabled(&agent["browser"]) && request.extensions().get::<std::sync::Arc<browser::Runtime>>().is_some() {
        let mut definitions = json!({"tools":{}});
        browser::add_stored_tools(&mut definitions);
        if let Some(tool) = definitions["tools"].get(&tool_id) {
            return native_json(StatusCode::OK, tool.clone(), request.headers());
        }
    }
    let tool = if agent["source"] == "stored" {
        match serialized_read::project(
            &storage,
            &scope,
            &agent_id,
            agent,
            request.extensions(),
            request.uri(),
            auth.as_ref(),
        )
        .await
        {
            Ok(projected) => projected["tools"].clone(),
            Err(_) => return snapshot_unavailable(&request),
        }
    } else {
        agent["tools"].clone()
    };
    let Some(tool) = assigned_tool(&tool, &tool_id) else {
        return not_found("Tool not found".to_owned(), &request);
    };
    native_json(StatusCode::OK, tool.clone(), request.headers())
}

fn assigned_tool<'a>(tools: &'a Value, tool_id: &str) -> Option<&'a Value> {
    tools.as_object().and_then(|tools| {
        tools
            .values()
            .find(|tool| tool.get("id").and_then(Value::as_str) == Some(tool_id))
    })
}

pub(in crate::units) async fn execute_agent_tool(
    Extension(storage): Extension<ProjectReads>,
    Path((agent_id, tool_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    let Ok(auth) = resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    };
    if request.method() != Method::POST {
        return request_gate::not_found(&request);
    }
    let scope = match StoredScope::require(request.extensions(), request.headers()) {
        Ok(scope) => scope,
        Err(refused) => return *refused,
    };
    let (parts, body) = request.into_parts();
    let bytes = match axum::body::to_bytes(body, AGENT_BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error": "Request body too large"}),
                &parts.headers,
            );
        }
    };
    let request = Request::from_parts(parts, axum::body::Body::from(bytes.clone()));
    let mut object = match parse_tool_body(&bytes, request.headers()) {
        Ok(object) => object,
        Err(response) => return response,
    };
    let Some(data) = object.remove("data") else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "data", "message": "data is required"}]}),
            request.headers(),
        );
    };
    if let Some(context) = object.get("requestContext")
        && !context.is_object()
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "requestContext",
                    "message": format!(
                        "Invalid input: expected record, received {}",
                        json_type_name(Some(context))
                    ),
                }]
            }),
            request.headers(),
        );
    }
    let agent = match agent_detail(&storage, &scope, &agent_id, &serde_json::Map::new()).await {
        Ok(Some(agent)) => agent,
        Ok(None) => return not_found(format!("Agent with id {agent_id} not found"), &request),
        Err(_) => return snapshot_unavailable(&request),
    };
    let configured_browser = browser::enabled(&agent["browser"]);
    let tools = if agent["source"] == "stored" {
        match serialized_read::project(
            &storage,
            &scope,
            &agent_id,
            agent,
            request.extensions(),
            request.uri(),
            Some(&auth),
        )
        .await
        {
            Ok(projected) => projected["tools"].clone(),
            Err(_) => return snapshot_unavailable(&request),
        }
    } else {
        agent["tools"].clone()
    };
    if browser::tool_name(&tool_id).is_some()
        && let Some(runtime) = if configured_browser { request.extensions().get::<std::sync::Arc<browser::Runtime>>() } else { browser::runtime(request.extensions(), &agent_id) }
    {
        let thread = object
            .get("requestContext")
            .and_then(|ctx| {
                ctx.get("threadId")
                    .or_else(|| ctx.get("scarlett__threadId"))
            })
            .and_then(Value::as_str);
        let tools = runtime.tools(&scope, &agent_id, thread);
        let (status, result) = match tools.call(&tool_id, &data).await {
            Ok(result) => (StatusCode::OK, result),
            Err(error) => (StatusCode::BAD_REQUEST, json!({"error":error})),
        };
        return native_json(status, result, request.headers());
    }
    if assigned_tool(&tools, &tool_id).is_none() {
        return not_found("Tool not found".to_owned(), &request);
    }
    if tool_id == "run-workflow" {
        let services = crate::units::workflows::dynamic::Services {
            storage: &storage,
            extensions: request.extensions(),
            headers: request.headers(),
        };
        return workflow_management::run(&services, &scope, data, object.remove("requestContext"))
            .await;
    }
    if tool_id == "create-workflow" {
        return create_workflow::execute(storage, request, data, object.remove("requestContext"))
            .await;
    }
    if matches!(
        tool_id.as_str(),
        "list-workflows" | "get-workflow" | "delete-workflow"
    ) {
        return workflow_management::execute(&storage, &scope, &tool_id, &data, request.headers())
            .await;
    }
    dispatch_tool(
        &tool_id,
        &data,
        request.headers(),
        &storage,
        &auth,
        Some(&agent_id),
        Some(&scope),
    )
    .await
}
