use axum::extract::{Extension, Path, Request};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::sync::OnceLock;

use super::factory_request_auth::{RequestAuth, resolve_request_auth};
#[path = "factory-agent-create-workflow.rs"]
mod create_workflow;
#[path = "factory-agent-direct-inbox.rs"]
mod direct_inbox;
#[cfg_attr(not(test), allow(dead_code))]
#[path = "factory-agent-ma01-routes.rs"]
pub(super) mod ma01_routes;
#[path = "factory-agent-save-workflow.rs"]
mod save_workflow;
#[path = "factory-agent-workflow-management.rs"]
mod workflow_management;
#[cfg(target_os = "linux")]
#[path = "factory-agent-workspace-reads.rs"]
mod workspace_reads;
use super::browser;
use super::factory_request_gate;
use super::factory_scarlett_task_tools;
use super::{ProjectReads, native_json};
use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;

#[path = "factory-agent-builtins.rs"]
mod builtins;
#[path = "factory-agent-serialized-read.rs"]
mod serialized_read;
static REGISTRY_SNAPSHOT: std::sync::LazyLock<Value> = std::sync::LazyLock::new(builtins::registry);
const COMMON_BINARIES: [&str; 20] = [
    "python", "python3", "node", "npm", "pnpm", "yarn", "bun", "git", "rg", "fd", "fdfind", "curl",
    "wget", "docker", "make", "gcc", "g++", "go", "rustc", "cargo",
];
static COMMON_BINARIES_LINE: OnceLock<String> = OnceLock::new();

pub(super) fn registry() -> &'static Value {
    &REGISTRY_SNAPSHOT
}

pub(super) fn rendered_agent(view: &str, id: &str) -> Option<Value> {
    let mut agent = REGISTRY_SNAPSHOT.get(view)?.get(id)?.clone();
    render_instructions(&mut agent);
    Some(agent)
}

fn rendered_agents(view: &str) -> Value {
    let mut agents = registry()[view].clone();
    if let Some(rows) = agents.as_object_mut() {
        rows.values_mut().for_each(render_instructions);
    }
    agents
}

fn render_instructions(agent: &mut Value) {
    let today = chrono::Utc::now().date_naive().to_string();
    let binaries = common_binaries_line();
    if let Some(Value::String(instructions)) = agent.get_mut("instructions") {
        date_prompt(instructions, &today);
        set_common_binaries(instructions, binaries);
    }
}

fn common_binaries_line() -> &'static str {
    COMMON_BINARIES_LINE
        .get_or_init(|| binaries_line(std::env::var_os("PATH").as_deref()))
        .as_str()
}

fn binaries_line(path: Option<&OsStr>) -> String {
    let paths: Option<Vec<_>> = path.map(std::env::split_paths).map(Iterator::collect);
    COMMON_BINARIES
        .iter()
        .map(|name| {
            let resolved = paths
                .as_ref()
                .and_then(|dirs| {
                    dirs.iter().find_map(|dir| {
                        let candidate = dir.join(name);
                        let metadata = std::fs::metadata(&candidate).ok()?;
                        (metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
                            .then_some(candidate)
                    })
                })
                .map(|candidate| {
                    let basename = candidate.file_name().map(OsStr::to_os_string);
                    match (candidate.parent(), basename) {
                        (Some(parent), Some(name)) => match std::fs::canonicalize(parent) {
                            Ok(directory) => directory.join(name),
                            Err(_) => candidate,
                        },
                        _ => candidate,
                    }
                });
            match resolved {
                Some(path) => format!("{name}: {}", path.display()),
                None => format!("{name}: not found"),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn set_common_binaries(instructions: &mut String, line: &str) {
    const START: &str = "\nCommon binaries: ";
    const END: &str = "\nDate: ";
    let Some(start) = instructions.find(START).map(|at| at + START.len()) else {
        return;
    };
    let Some(relative_end) = instructions[start..].find(END) else {
        return;
    };
    instructions.replace_range(start..start + relative_end, line);
}

fn date_prompt(instructions: &mut String, today: &str) {
    const LABEL: &str = "\nDate: ";
    let Some(start) = instructions.find(LABEL).map(|at| at + LABEL.len()) else {
        return;
    };
    let end = start + today.len();
    let dated = instructions
        .get(start..end)
        .is_some_and(|date| chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok());
    if dated {
        instructions.replace_range(start..end, today);
    }
}

pub(super) fn agent_is_registered(agent_id: &str) -> bool {
    registry()
        .get("agents")
        .and_then(|map| map.get(agent_id))
        .is_some()
}

fn not_found(message: String, request: &Request) -> Response {
    not_found_response(message, request.headers())
}

pub(super) fn agent_not_found(agent_id: &str, headers: &HeaderMap) -> Response {
    not_found_response(format!("Agent with id {agent_id} not found"), headers)
}

fn not_found_response(message: String, headers: &HeaderMap) -> Response {
    native_json(StatusCode::NOT_FOUND, json!({"error": message}), headers)
}
pub(super) fn route_gate_failure(request: &Request) -> Option<Response> {
    if !factory_request_gate::local_request(request) {
        return Some(native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        ));
    }
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return Some(factory_request_gate::not_found(request));
    }
    None
}

pub(super) fn string_schema_issue(field: &str, value: Option<&Value>) -> Option<Value> {
    if value.is_some_and(Value::is_string) {
        return None;
    }
    let received = json_type_name(value);
    Some(json!({
        "field": field,
        "message": format!("Invalid input: expected string, received {received}")
    }))
}

pub(super) fn optional_string_schema_issue(field: &str, value: Option<&Value>) -> Option<Value> {
    value.and_then(|_| string_schema_issue(field, value))
}

pub(super) fn json_type_name(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(number)) if number.as_f64().is_none() => {
            if number.as_str().starts_with('-') {
                "-Infinity"
            } else {
                "Infinity"
            }
        }
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn execution_type_issue(field: &str, value: Option<&Value>, expected: &str) -> Value {
    json!({
        "field": field,
        "message": format!(
            "Invalid input: expected {expected}, received {}",
            json_type_name(value)
        )
    })
}

fn execution_union_issue(field: &str) -> Value {
    json!({"field": field, "message": "Invalid input"})
}

fn optional_execution_type_issue(
    field: &str,
    value: Option<&Value>,
    expected: &str,
    matches: fn(&Value) -> bool,
) -> Option<Value> {
    value
        .filter(|value| !matches(value))
        .map(|value| execution_type_issue(field, Some(value), expected))
}

fn required_execution_type_issue(
    field: &str,
    value: Option<&Value>,
    expected: &str,
    matches: fn(&Value) -> bool,
) -> Option<Value> {
    match value {
        Some(value) if matches(value) => None,
        Some(value) => Some(execution_type_issue(field, Some(value), expected)),
        None => Some(execution_type_issue(field, None, expected)),
    }
}

type ExecutionTypeField = (&'static str, &'static str, fn(&Value) -> bool);

fn execution_type_issues(
    body: &serde_json::Map<String, Value>,
    fields: &[ExecutionTypeField],
) -> Vec<Value> {
    fields
        .iter()
        .copied()
        .filter_map(|(field, expected, matches)| {
            optional_execution_type_issue(field, body.get(field), expected, matches)
        })
        .collect()
}

fn nested_execution_type_issues(
    body: &serde_json::Map<String, Value>,
    prefix: &str,
    fields: &[ExecutionTypeField],
) -> Vec<Value> {
    fields
        .iter()
        .copied()
        .filter_map(|(field, expected, matches)| {
            body.get(field)
                .filter(|value| !matches(value))
                .map(|value| {
                    execution_type_issue(&format!("{prefix}.{field}"), Some(value), expected)
                })
        })
        .collect()
}

fn optional_execution_enum_issue(
    field: &str,
    value: Option<&Value>,
    choices: &[&str],
) -> Option<Value> {
    value
        .filter(|value| value.as_str().is_none_or(|value| !choices.contains(&value)))
        .map(|_| execution_enum_issue(field, choices))
}

fn execution_enum_issue(field: &str, choices: &[&str]) -> Value {
    let options = choices
        .iter()
        .map(|choice| format!("\"{choice}\""))
        .collect::<Vec<_>>()
        .join("|");
    json!({
        "field": field,
        "message": format!("Invalid option: expected one of {options}")
    })
}

fn validate_messages(body: &serde_json::Map<String, Value>) -> Vec<Value> {
    match body.get("messages") {
        Some(messages) if messages.is_string() || messages.is_array() => Vec::new(),
        _ => vec![execution_union_issue("messages")],
    }
}

fn validate_memory(body: &serde_json::Map<String, Value>) -> Vec<Value> {
    let Some(memory_value) = body.get("memory") else {
        return Vec::new();
    };
    let Some(memory) = memory_value.as_object() else {
        return vec![execution_type_issue("memory", Some(memory_value), "object")];
    };
    let thread_issue = match memory.get("thread") {
        Some(Value::String(_)) => None,
        Some(Value::Object(thread)) if thread.get("id").is_some_and(Value::is_string) => None,
        _ => Some(execution_union_issue("memory.thread")),
    };
    std::iter::once(thread_issue)
        .flatten()
        .chain(nested_execution_type_issues(
            memory,
            "memory",
            &[
                ("resource", "string", Value::is_string),
                ("options", "record", Value::is_object),
                ("readOnly", "boolean", Value::is_boolean),
            ],
        ))
        .collect()
}

fn version_value_issue(agent_id: &str, version: &Value) -> Option<Value> {
    let valid = version.as_object().is_some_and(|version| {
        version.get("versionId").is_some_and(Value::is_string)
            || version
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|status| matches!(status, "draft" | "published"))
    });
    (!valid).then(|| execution_union_issue(&format!("versions.agents.{agent_id}")))
}

fn validate_version_agents(agents: &Value) -> Vec<Value> {
    let Some(agents) = agents.as_object() else {
        return vec![execution_type_issue(
            "versions.agents",
            Some(agents),
            "record",
        )];
    };
    agents
        .iter()
        .filter_map(|(agent_id, version)| version_value_issue(agent_id, version))
        .collect()
}

pub(super) fn validate_versions(body: &serde_json::Map<String, Value>) -> Vec<Value> {
    let Some(versions_value) = body.get("versions") else {
        return Vec::new();
    };
    let Some(versions) = versions_value.as_object() else {
        return vec![execution_type_issue(
            "versions",
            Some(versions_value),
            "object",
        )];
    };
    versions
        .get("agents")
        .map(validate_version_agents)
        .unwrap_or_default()
        .into_iter()
        .chain(optional_execution_enum_issue(
            "versions.defaultStatus",
            versions.get("defaultStatus"),
            &["draft", "published"],
        ))
        .collect()
}

fn validate_provider_options(body: &serde_json::Map<String, Value>) -> Vec<Value> {
    let Some(provider_options) = body.get("providerOptions") else {
        return Vec::new();
    };
    let Some(provider_options) = provider_options.as_object() else {
        return vec![execution_type_issue(
            "providerOptions",
            Some(provider_options),
            "record",
        )];
    };
    provider_options
        .iter()
        .filter(|(_, options)| !options.is_object())
        .map(|(provider, options)| {
            execution_type_issue(
                &format!("providerOptions.{provider}"),
                Some(options),
                "record",
            )
        })
        .collect()
}

fn validate_active_tools(body: &serde_json::Map<String, Value>) -> Vec<Value> {
    let type_issue = optional_execution_type_issue(
        "activeTools",
        body.get("activeTools"),
        "array",
        Value::is_array,
    );
    let item_issues = body
        .get("activeTools")
        .and_then(Value::as_array)
        .into_iter()
        .flat_map(|tools| tools.iter().enumerate())
        .filter(|(_, tool)| !tool.is_string())
        .map(|(index, tool)| {
            execution_type_issue(&format!("activeTools.{index}"), Some(tool), "string")
        })
        .collect::<Vec<_>>();
    type_issue.into_iter().chain(item_issues).collect()
}

fn validate_tool_choice(body: &serde_json::Map<String, Value>) -> Vec<Value> {
    let invalid = body.get("toolChoice").is_some_and(|tool_choice| {
        !tool_choice
            .as_str()
            .is_some_and(|choice| matches!(choice, "auto" | "none" | "required"))
            && !tool_choice.as_object().is_some_and(|choice| {
                choice.get("type").and_then(Value::as_str) == Some("tool")
                    && choice.get("toolName").is_some_and(Value::is_string)
            })
    });
    invalid
        .then(|| execution_union_issue("toolChoice"))
        .into_iter()
        .collect()
}

fn validate_tool_fields(body: &serde_json::Map<String, Value>) -> Vec<Value> {
    validate_active_tools(body)
        .into_iter()
        .chain(execution_type_issues(
            body,
            &[
                ("toolsets", "record", Value::is_object),
                ("clientTools", "record", Value::is_object),
            ],
        ))
        .chain(validate_tool_choice(body))
        .chain(execution_type_issues(
            body,
            &[("requireToolApproval", "boolean", Value::is_boolean)],
        ))
        .chain(execution_type_issues(
            body,
            &[("scorers", "record", Value::is_object)],
        ))
        .chain(execution_type_issues(
            body,
            &[("returnScorerData", "boolean", Value::is_boolean)],
        ))
        .collect()
}

fn validate_string_array(
    body: &serde_json::Map<String, Value>,
    field: &str,
    path: &str,
) -> Vec<Value> {
    let type_issue = optional_execution_type_issue(path, body.get(field), "array", Value::is_array);
    let item_issues = body
        .get(field)
        .and_then(Value::as_array)
        .into_iter()
        .flat_map(|values| values.iter().enumerate())
        .filter(|(_, value)| !value.is_string())
        .map(|(index, value)| {
            execution_type_issue(&format!("{path}.{index}"), Some(value), "string")
        })
        .collect::<Vec<_>>();
    type_issue.into_iter().chain(item_issues).collect()
}

fn validate_tracing_options(body: &serde_json::Map<String, Value>) -> Vec<Value> {
    let Some(tracing_value) = body.get("tracingOptions") else {
        return Vec::new();
    };
    let Some(tracing) = tracing_value.as_object() else {
        return vec![execution_type_issue(
            "tracingOptions",
            Some(tracing_value),
            "object",
        )];
    };
    nested_execution_type_issues(
        tracing,
        "tracingOptions",
        &[
            ("rootSpanName", "string", Value::is_string),
            ("traceId", "string", Value::is_string),
            ("parentSpanId", "string", Value::is_string),
            ("metadata", "record", Value::is_object),
            ("nestUnderParent", "boolean", Value::is_boolean),
            ("hideInput", "boolean", Value::is_boolean),
            ("hideOutput", "boolean", Value::is_boolean),
        ],
    )
    .into_iter()
    .chain(
        ["requestContextKeys", "tags"]
            .into_iter()
            .flat_map(|field| {
                validate_string_array(tracing, field, &format!("tracingOptions.{field}"))
            }),
    )
    .collect()
}

fn validate_structured_output(body: &serde_json::Map<String, Value>) -> Vec<Value> {
    let Some(output_value) = body.get("structuredOutput") else {
        return Vec::new();
    };
    let Some(output) = output_value.as_object() else {
        return vec![execution_type_issue(
            "structuredOutput",
            Some(output_value),
            "object",
        )];
    };
    std::iter::once(required_execution_type_issue(
        "structuredOutput.schema",
        output.get("schema"),
        "object",
        Value::is_object,
    ))
    .flatten()
    .chain(nested_execution_type_issues(
        output,
        "structuredOutput",
        &[
            ("instructions", "string", Value::is_string),
            ("jsonPromptInjection", "boolean", Value::is_boolean),
        ],
    ))
    .chain(optional_execution_enum_issue(
        "structuredOutput.errorStrategy",
        output.get("errorStrategy"),
        &["strict", "warn", "fallback"],
    ))
    .collect()
}

fn validate_until_idle(body: &serde_json::Map<String, Value>) -> Vec<Value> {
    let invalid = body.get("untilIdle").is_some_and(|until_idle| {
        !until_idle.is_boolean()
            && !until_idle.as_object().is_some_and(|until_idle| {
                until_idle.get("maxIdleMs").is_none_or(|max_idle| {
                    max_idle
                        .as_f64()
                        .is_some_and(|value| value > 0.0 && value.fract() == 0.0)
                })
            })
    });
    invalid
        .then(|| execution_union_issue("untilIdle"))
        .into_iter()
        .collect()
}

fn validate_older_fields(body: &serde_json::Map<String, Value>, older_data: bool) -> Vec<Value> {
    if !older_data {
        return Vec::new();
    }
    ["resourceId", "resourceid", "threadId"]
        .into_iter()
        .filter_map(|field| {
            body.get(field)
                .and_then(|value| string_schema_issue(field, Some(value)))
        })
        .collect()
}

fn validate_agent_body_value(payload: &Value, older_data: bool) -> Vec<Value> {
    let Some(body) = payload.as_object() else {
        return vec![execution_type_issue("root", Some(payload), "object")];
    };
    [
        validate_messages(body),
        execution_type_issues(body, &[("context", "array", Value::is_array)]),
        validate_memory(body),
        execution_type_issues(
            body,
            &[
                ("runId", "string", Value::is_string),
                ("savePerStep", "boolean", Value::is_boolean),
                ("requestContext", "record", Value::is_object),
            ],
        ),
        validate_versions(body),
        execution_type_issues(
            body,
            &[
                ("maxSteps", "number", Value::is_number),
                ("model", "string", Value::is_string),
            ],
        ),
        validate_provider_options(body),
        validate_tool_fields(body),
        validate_tracing_options(body),
        validate_structured_output(body),
        validate_until_idle(body),
        validate_older_fields(body, older_data),
    ]
    .into_iter()
    .flatten()
    .collect()
}

async fn parse_agent_execution_request(request: Request) -> Result<(Request, Value), Response> {
    let (parts, body) = request.into_parts();
    let headers = parts.headers.clone();
    let bytes = axum::body::to_bytes(body, 1_048_576).await.map_err(|_| {
        native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "body", "message": "Invalid request body"}]}),
            &headers,
        )
    })?;
    let request = Request::from_parts(parts, axum::body::Body::from(bytes.clone()));
    let payload = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice::<Value>(&bytes).map_err(|_| {
            native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "body", "message": "Invalid JSON"}]}),
                request.headers(),
            )
        })?
    };
    Ok((request, payload))
}

fn validate_agent_execution_value(
    payload: &Value,
    older_data: bool,
    headers: &HeaderMap,
) -> Result<(), Response> {
    let issues = validate_agent_body_value(payload, older_data);
    if !issues.is_empty() {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": issues}),
            headers,
        ));
    }
    if payload
        .get("messages")
        .and_then(Value::as_str)
        .is_some_and(str::is_empty)
    {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "messages is required"}),
            headers,
        ));
    }
    Ok(())
}

pub(super) async fn validate_agent_execution_body(
    request: Request,
) -> Result<(Request, Value), Response> {
    let (request, payload) = parse_agent_execution_request(request).await?;
    validate_agent_execution_value(&payload, false, request.headers())?;
    Ok((request, payload))
}

fn normalized_query(request: &Request) -> serde_json::Map<String, Value> {
    let mut plain: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut bracketed: std::collections::BTreeMap<String, serde_json::Map<String, Value>> =
        std::collections::BTreeMap::new();
    let mut arrays = std::collections::BTreeSet::new();
    let raw = request.uri().query().unwrap_or_default();
    for (key, value) in form_urlencoded::parse(raw.as_bytes()) {
        if let Some(parent) = key.strip_suffix("[]") {
            arrays.insert(parent.to_owned());
            plain
                .entry(parent.to_owned())
                .or_default()
                .push(value.into_owned());
            continue;
        }
        match bracket_key(&key) {
            Some((parent, child)) => {
                bracketed
                    .entry(parent.to_owned())
                    .or_default()
                    .entry(child.to_owned())
                    .or_insert_with(|| Value::String(value.into_owned()));
            }
            None => plain
                .entry(key.into_owned())
                .or_default()
                .push(value.into_owned()),
        }
    }
    let mut query: serde_json::Map<String, Value> = plain
        .into_iter()
        .map(|(key, values)| {
            let value = match <[String; 1]>::try_from(values) {
                Ok([single]) if !arrays.contains(&key) => Value::String(single),
                Ok([single]) => Value::Array(vec![Value::String(single)]),
                Err(values) => Value::Array(values.into_iter().map(Value::String).collect()),
            };
            (key, value)
        })
        .collect();
    for (parent, children) in bracketed {
        query
            .entry(parent)
            .or_insert_with(|| Value::String(Value::Object(children).to_string()));
    }
    query
}

fn bracket_key(key: &str) -> Option<(&str, &str)> {
    let (parent, rest) = key.split_once('[')?;
    let child = rest.strip_suffix(']')?;
    (!parent.is_empty() && !child.is_empty() && !child.contains(']')).then_some((parent, child))
}

fn invalid_query(issues: Vec<Value>, request: &Request) -> Option<Response> {
    (!issues.is_empty()).then(|| {
        native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid query parameters", "issues": issues}),
            request.headers(),
        )
    })
}

fn snapshot_unavailable(request: &Request) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "Internal server error."}),
        request.headers(),
    )
}

pub(super) async fn list_agents(
    Extension(storage): Extension<ProjectReads>,
    Extension(models): Extension<
        std::sync::Arc<super::factory_scarlett_api_stored_agents::models::Selections>,
    >,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let query = normalized_query(&request);
    let issues = optional_string_schema_issue("partial", query.get("partial"))
        .into_iter()
        .collect();
    if let Some(response) = invalid_query(issues, &request) {
        return response;
    }
    let key = if query.get("partial").and_then(Value::as_str) == Some("true") {
        "partialAgents"
    } else {
        "agents"
    };
    let mut agents = rendered_agents(key);
    let stored = match super::factory_scarlett_api_stored_agents::editor_agents(&storage.pool).await
    {
        Ok(agents) => agents,
        Err(_) => return snapshot_unavailable(&request),
    };
    if let Some(agents) = agents.as_object_mut() {
        for mut agent in stored {
            let Some(id) = agent.get("id").and_then(Value::as_str).map(str::to_owned) else {
                continue;
            };
            super::factory_scarlett_api_stored_agents::mark_editor_capabilities(&mut agent);
            agents.entry(id).or_insert(agent);
        }
        if key == "agents"
            && let Some(agent) = agents.get_mut("code-agent")
        {
            browser::add_tools(request.extensions(), "code-agent", agent);
        }
        if let Err(error) = models.project_all(agents).await {
            tracing::error!(%error, "agent model selection read failed");
            return snapshot_unavailable(&request);
        }
        let auth = resolve_request_auth(&request).ok();
        let stored = agents
            .iter()
            .filter(|(_, agent)| agent["source"] == "stored")
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in stored {
            let Some(agent) = agents.get_mut(&id).map(Value::take) else {
                continue;
            };
            match serialized_read::project(
                &storage,
                &id,
                agent,
                request.extensions(),
                request.uri(),
                auth.as_ref(),
            )
            .await
            {
                Ok(mut agent) => {
                    if let Some(workflows) = agent["workflows"].as_object_mut() {
                        workflows
                            .values_mut()
                            .filter_map(Value::as_object_mut)
                            .for_each(|workflow| {
                                workflow.remove("steps");
                            });
                    }
                    agent["id"] = json!(id);
                    agents.insert(id, agent);
                }
                Err(error) => {
                    tracing::warn!(%error, agent = %id, "stored agent could not be listed");
                    agents.remove(&id);
                }
            }
        }
    }
    if key == "partialAgents" {
        omit_tool_schemas(&mut agents);
    }
    native_json(StatusCode::OK, agents, request.headers())
}

fn omit_tool_schemas(agents: &mut Value) {
    for tool in agents
        .as_object_mut()
        .into_iter()
        .flatten()
        .filter_map(|(_, agent)| agent.get_mut("tools"))
        .filter_map(Value::as_object_mut)
        .flatten()
        .map(|(_, tool)| tool)
        .filter_map(Value::as_object_mut)
    {
        for field in ["inputSchema", "outputSchema", "requestContextSchema"] {
            tool.remove(field);
        }
    }
}

pub(super) async fn list_agent_providers(request: Request) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let Some(providers_response) = provider_listing() else {
        return snapshot_unavailable(&request);
    };
    native_json(StatusCode::OK, providers_response, request.headers())
}

fn provider_listing() -> Option<Value> {
    let providers = scarlett_core::catalog::providers()?;
    if matches!(
        std::env::var("AUTO_BLOCK_EXTERNAL_PROVIDERS").as_deref(),
        Ok("true" | "1")
    ) {
        return Some(json!({"providers": []}));
    }
    let providers = providers
        .iter()
        .map(|(id, provider)| provider_listing_entry(id, provider))
        .collect::<Vec<_>>();
    Some(json!({"providers": providers}))
}

fn provider_listing_entry(id: &str, provider: &Value) -> Value {
    let mut entry = serde_json::Map::new();
    entry.insert("id".to_owned(), json!(id));
    if let Some(name) = provider.get("name") {
        entry.insert("name".to_owned(), name.clone());
    }
    let name = provider
        .get("name")
        .and_then(Value::as_str)
        .map_or("", |name| name);
    let label = provider
        .get("label")
        .and_then(Value::as_str)
        .filter(|label| !label.is_empty())
        .map_or(name, |label| label);
    entry.insert("label".to_owned(), json!(label));
    let description = provider
        .get("description")
        .and_then(Value::as_str)
        .filter(|description| !description.is_empty())
        .map_or("", |description| description);
    entry.insert("description".to_owned(), json!(description));
    if let Some(env_var) = provider.get("apiKeyEnvVar") {
        entry.insert("envVar".to_owned(), env_var.clone());
    }
    entry.insert(
        "connected".to_owned(),
        json!(provider_env_is_configured(provider.get("apiKeyEnvVar"))),
    );
    for field in ["docUrl", "models", "modelReleaseDates"] {
        if let Some(value) = provider.get(field) {
            entry.insert(field.to_owned(), value.clone());
        }
    }
    Value::Object(entry)
}

fn provider_env_is_configured(env_vars: Option<&Value>) -> bool {
    let Some(env_vars) = env_vars else {
        return false;
    };
    let names = env_vars
        .as_array()
        .map_or_else(|| vec![env_vars], |values| values.iter().collect());
    names.into_iter().all(|name| {
        name.as_str()
            .and_then(std::env::var_os)
            .is_some_and(|value| !value.is_empty())
    })
}

pub(super) fn malformed_json(
    bytes: &[u8],
    error: &serde_json::Error,
    headers: &HeaderMap,
) -> Response {
    let text = String::from_utf8_lossy(bytes);
    let message = json_parse_error(&text).unwrap_or_else(|| error.to_string());
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": [{"field": "body", "message": message}]}),
        headers,
    )
}

pub(super) fn root_not_object(payload: &Value, headers: &axum::http::HeaderMap) -> Response {
    root_not_expected(json_type_name(Some(payload)), headers)
}

pub(super) fn root_not_expected(received: &str, headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": [{"field": "root", "message": format!("Invalid input: expected object, received {received}")}]}),
        headers,
    )
}

pub(super) async fn enhance_instructions(
    Extension(storage): Extension<ProjectReads>,
    Extension(models): Extension<
        std::sync::Arc<super::factory_scarlett_api_stored_agents::models::Selections>,
    >,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if !factory_request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    if request.method() != Method::POST {
        return factory_request_gate::not_found(&request);
    }
    let (parts, body) = request.into_parts();
    let bytes = match axum::body::to_bytes(body, 1_048_576).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "body", "message": "Invalid request body"}]}),
                &parts.headers,
            );
        }
    };
    if bytes.is_empty() {
        return root_not_expected("undefined", &parts.headers);
    }
    let request = Request::from_parts(parts, axum::body::Body::from(bytes.clone()));
    let payload = match serde_json::from_slice::<Value>(&bytes) {
        Ok(payload) => payload,
        Err(error) => return malformed_json(&bytes, &error, request.headers()),
    };
    let Some(object) = payload.as_object() else {
        return root_not_object(&payload, request.headers());
    };
    let issues = ["instructions", "comment"]
        .into_iter()
        .filter_map(|field| string_schema_issue(field, object.get(field)))
        .collect::<Vec<_>>();
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": issues}),
            request.headers(),
        );
    }
    let agent = match agent_detail(&storage, &agent_id, &serde_json::Map::new()).await {
        Ok(Some(agent)) => agent,
        Ok(None) => return not_found(format!("Agent with id {agent_id} not found"), &request),
        Err(_) => return snapshot_unavailable(&request),
    };
    use super::factory_scarlett_api_agent_generate::enhance;
    use super::factory_scarlett_api_stored_agents::models::Selections;
    let model = match Selections::generation(Some(&models), &agent_id, &agent, false).await {
        Ok(model) => model,
        Err(error) => {
            tracing::error!(%error, "agent model selection read failed");
            return snapshot_unavailable(&request);
        }
    };
    let Some(model) = model else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"No model with a configured API key found. Please set the required environment variable for your model provider."}),
            request.headers(),
        );
    };
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error": "unauthorized"}),
                request.headers(),
            );
        }
    };
    let tenant = format!("org:{}:user:{}", auth.org_id, auth.user_id);
    let policy = format!("agent-enhance:{}", model);
    match enhance::execute(
        &storage,
        &auth.user_id,
        &model,
        object["instructions"].as_str().unwrap_or_default(),
        object["comment"].as_str().unwrap_or_default(),
        request.headers(),
        &tenant,
        &policy,
    )
    .await
    {
        Ok(body) => native_json(StatusCode::OK, body, request.headers()),
        Err(response) => response,
    }
}

pub(super) fn listing_name(tool_id: &str) -> Option<&'static str> {
    [
        "list-available-agents",
        "list-available-tools",
        "list-available-workflows",
        "list-available-classifiers",
    ]
    .into_iter()
    .find(|name| *name == tool_id)
}

pub(super) async fn execute_tool(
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
        return factory_request_gate::not_found(&request);
    }
    #[cfg(target_os = "linux")]
    if matches!(
        tool_id.as_str(),
        "view" | "file_stat" | "find_files" | "search_content"
    ) {
        return workspace_reads::execute(&storage, &tool_id, request).await;
    }
    let (data, headers) = match read_tool_call(request).await {
        Ok(call) => call,
        Err(response) => return response,
    };
    dispatch_tool(&tool_id, &data, &headers, &storage, &auth, None).await
}

async fn read_tool_call(request: Request) -> Result<(Value, HeaderMap), Response> {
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
    let data = tool_data(&bytes, &parts.headers)?;
    Ok((data, parts.headers))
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

fn tool_data(bytes: &[u8], headers: &HeaderMap) -> Result<Value, Response> {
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
    Ok(data)
}

async fn dispatch_tool(
    tool_id: &str,
    data: &Value,
    headers: &HeaderMap,
    storage: &ProjectReads,
    auth: &RequestAuth,
    agent_id: Option<&str>,
) -> Response {
    if tool_id == "notification-inbox" {
        return direct_inbox::execute(storage, auth, agent_id, data, headers).await;
    }
    if builder_name(tool_id).is_some() {
        let (status, body) = builder_call(tool_id, data, &storage.pool).await;
        return native_json(status, body, headers);
    }
    if let Some(task_tool) = factory_scarlett_task_tools::TaskTool::parse(tool_id) {
        return super::native_raw_json(StatusCode::OK, task_tool.http_answer(data), headers);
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

pub(super) fn builder_name(tool_id: &str) -> Option<&'static str> {
    match tool_id {
        "save-workflow" => Some("save-workflow"),
        _ => listing_name(tool_id),
    }
}

async fn builder_call(name: &str, data: &Value, pool: &sqlx::PgPool) -> (StatusCode, Value) {
    match name {
        "save-workflow" => save_workflow::execute(data, pool).await,
        "list-available-workflows" => {
            let result = super::factory_workflow_live_catalog::builder_listing(pool).await;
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
        _ => match listing(name) {
            Some(value) => (StatusCode::OK, value),
            None => (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Listing snapshot is missing this tool"}),
            ),
        },
    }
}

pub(super) struct BuilderStore {
    pub pool: sqlx::PgPool,
    pub browser: Option<browser::Tools>,
}

pub(super) struct BuilderResolver<'a> {
    pub registered: &'a [&'a str],
    pub builder: &'a BuilderStore,
    pub approval: Option<&'a super::factory_scarlett_api_agent_generate::approval::Gate>,
    pub task_tools: bool,
    pub task_thread: Option<&'a str>,
    pub task_read_only: bool,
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
            && let Some(tool) = super::factory_scarlett_task_tools::TaskTool::parse(name)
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
                && !matches!(tool, super::factory_scarlett_task_tools::TaskTool::Check)
            {
                return Ok(Some(Err("Task memory is read-only".to_owned())));
            }
            let result = if let Some(thread) = self.task_thread {
                super::factory_scarlett_task_store::answer(&self.builder.pool, thread, tool, &args)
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
        if builder_name(name).is_none() && browser::tool_name(name).is_none() {
            return Err(scarlett_runtime::turn::FactoryError::new(
                "No handler for this registered tool",
            ));
        }
        let Ok(args) = serde_json::from_str::<Value>(arguments) else {
            return Ok(Some(Err("Invalid JSON tool arguments".to_owned())));
        };
        Ok(Some(self.builder.call(name, &args).await))
    }
}

impl BuilderStore {
    pub(super) async fn call(&self, name: &str, args: &Value) -> Result<Value, String> {
        if let Some(tools) = &self.browser
            && browser::tool_name(name).is_some()
        {
            return tools.call(name, args).await;
        }
        let (status, body) = builder_call(name, args, &self.pool).await;
        if status.is_success() {
            Ok(body)
        } else {
            Err(body.to_string())
        }
    }
}

pub(super) fn listing(tool_id: &str) -> Option<Value> {
    match tool_id {
        "list-available-agents" => Some(json!({"agents":available_agents()})),
        "list-available-classifiers" => Some(json!({"classifiers":[]})),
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

async fn agent_detail(
    storage: &ProjectReads,
    id: &str,
    query: &serde_json::Map<String, Value>,
) -> Result<Option<Value>, sqlx::Error> {
    if let Some(agent) = rendered_agent("agentDetails", id) {
        return Ok(Some(agent));
    }
    let status = query
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("published");
    let version = query
        .get("versionId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    let mut agent =
        super::factory_scarlett_api_stored_agents::editor_agent(&storage.pool, id, status, version)
            .await?
            .filter(|agent| agent["resolvedVersionId"].is_string());
    if let Some(agent) = agent.as_mut() {
        super::factory_scarlett_api_stored_agents::mark_editor_capabilities(agent);
    }
    Ok(agent)
}

pub(super) async fn get_agent(
    Extension(storage): Extension<ProjectReads>,
    Extension(models): Extension<
        std::sync::Arc<super::factory_scarlett_api_stored_agents::models::Selections>,
    >,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let query = normalized_query(&request);
    let issues =
        optional_execution_enum_issue("status", query.get("status"), &["draft", "published"])
            .into_iter()
            .chain(optional_string_schema_issue(
                "versionId",
                query.get("versionId"),
            ))
            .collect();
    if let Some(response) = invalid_query(issues, &request) {
        return response;
    }
    match agent_detail(&storage, &agent_id, &query).await {
        Ok(Some(mut agent)) => {
            let pinned = query.contains_key("versionId") || query.contains_key("status");
            if let Err(error) = models.project(&agent_id, &mut agent, pinned).await {
                tracing::error!(%error, "agent model selection read failed");
                return snapshot_unavailable(&request);
            }
            if agent["source"] == "stored" {
                let auth = resolve_request_auth(&request).ok();
                return match serialized_read::project(
                    &storage,
                    &agent_id,
                    agent,
                    request.extensions(),
                    request.uri(),
                    auth.as_ref(),
                )
                .await
                {
                    Ok(agent) => native_json(StatusCode::OK, agent, request.headers()),
                    Err(error) => {
                        tracing::warn!(%error, "stored agent detail resolution failed");
                        snapshot_unavailable(&request)
                    }
                };
            }
            browser::add_tools(request.extensions(), &agent_id, &mut agent);
            native_json(StatusCode::OK, agent, request.headers())
        }
        Ok(None) => not_found(format!("Agent with id {agent_id} not found"), &request),
        Err(_) => snapshot_unavailable(&request),
    }
}

pub(super) async fn list_tools(request: Request) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let Some(tools) = registry().get("tools").cloned() else {
        return snapshot_unavailable(&request);
    };
    native_json(StatusCode::OK, tools, request.headers())
}

pub(super) async fn get_tool(Path(tool_id): Path<String>, request: Request) -> Response {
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

pub(super) async fn get_agent_tool(
    Extension(storage): Extension<ProjectReads>,
    Path((agent_id, tool_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let auth = resolve_request_auth(&request).ok();
    let agent = match agent_detail(&storage, &agent_id, &serde_json::Map::new()).await {
        Ok(Some(agent)) => agent,
        Ok(None) => return not_found(format!("Agent with id {agent_id} not found"), &request),
        Err(_) => return snapshot_unavailable(&request),
    };
    if let Some(tool) = browser::definition(request.extensions(), &agent_id, &tool_id) {
        return native_json(StatusCode::OK, tool, request.headers());
    }
    let tool = if agent["source"] == "stored" {
        match serialized_read::project(
            &storage,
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

pub(super) async fn execute_agent_tool(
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
        return factory_request_gate::not_found(&request);
    }
    let (parts, body) = request.into_parts();
    let bytes = match axum::body::to_bytes(body, 1_048_576).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "body", "message": "Invalid request body"}]}),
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
    let agent = match agent_detail(&storage, &agent_id, &serde_json::Map::new()).await {
        Ok(Some(agent)) => agent,
        Ok(None) => return not_found(format!("Agent with id {agent_id} not found"), &request),
        Err(_) => return snapshot_unavailable(&request),
    };
    let tools = if agent["source"] == "stored" {
        match serialized_read::project(
            &storage,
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
        && let Some(runtime) = browser::runtime(request.extensions(), &agent_id)
    {
        let thread = object
            .get("requestContext")
            .and_then(|ctx| {
                ctx.get("threadId")
                    .or_else(|| ctx.get("scarlett__threadId"))
            })
            .and_then(Value::as_str);
        let tools = runtime.tools(&auth, thread);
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
        let services = super::factory_scarlett_api_workflows::dynamic::Services {
            storage: &storage,
            extensions: request.extensions(),
            headers: request.headers(),
        };
        return workflow_management::run(&services, data, object.remove("requestContext")).await;
    }
    if tool_id == "create-workflow" {
        return create_workflow::execute(storage, request, data, object.remove("requestContext"))
            .await;
    }
    if matches!(
        tool_id.as_str(),
        "list-workflows" | "get-workflow" | "delete-workflow"
    ) {
        return workflow_management::execute(&storage, &tool_id, &data, request.headers()).await;
    }
    dispatch_tool(
        &tool_id,
        &data,
        request.headers(),
        &storage,
        &auth,
        Some(&agent_id),
    )
    .await
}

#[path = "factory-agent-skill-read.rs"]
mod skill_read;
pub(super) use skill_read::get_agent_skill;

#[path = "factory-agent-plan-file.rs"]
mod agent_plan_file;

pub(super) async fn get_agent_plan(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let mut query = normalized_query(&request);
    let issues =
        required_execution_type_issue("path", query.get("path"), "string", Value::is_string)
            .into_iter()
            .chain(optional_execution_enum_issue(
                "status",
                query.get("status"),
                &["draft", "published"],
            ))
            .chain(optional_string_schema_issue(
                "versionId",
                query.get("versionId"),
            ))
            .collect();
    if let Some(response) = invalid_query(issues, &request) {
        return response;
    }
    let Some(Value::String(path)) = query.remove("path") else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid plan path"}),
            request.headers(),
        );
    };
    match agent_detail(&storage, &agent_id, &query).await {
        Ok(Some(agent)) => agent_plan_file::read(&storage, &agent, path, request).await,
        Ok(None) => not_found(format!("Agent with id {agent_id} not found"), &request),
        Err(_) => snapshot_unavailable(&request),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    #[test]
    fn registry_snapshot_parses() {
        assert!(
            super::REGISTRY_SNAPSHOT
                .get("agents")
                .is_some_and(Value::is_object)
        );
    }

    #[test]
    fn agent_prompts_carry_todays_utc_date_in_every_view() {
        let before = format!("\nDate: {}\n", chrono::Utc::now().date_naive());
        for view in ["agents", "partialAgents", "agentDetails"] {
            let registry = super::rendered_agents(view);
            let single = super::rendered_agent(view, "code-agent");
            let after = format!("\nDate: {}\n", chrono::Utc::now().date_naive());
            if before == after {
                assert_eq!(registry.get("code-agent"), single.as_ref());
            }
            let instructions = registry
                .pointer("/code-agent/instructions")
                .and_then(Value::as_str);
            assert!(
                instructions.is_some_and(|text| text.contains(&before) || text.contains(&after)),
                "{view} prompt is not dated today"
            );
        }
    }

    #[test]
    fn date_prompt_leaves_a_non_date_line_alone() {
        let original = "Platform: linux\nDate: unknown\nCurrent mode: build";
        let mut text = String::from(original);
        super::date_prompt(&mut text, "2026-12-07");
        assert_eq!(text, original);
    }

    #[test]
    fn set_common_binaries_replaces_only_the_segment() {
        let mut text = String::from("before\nCommon binaries: old, stale\nDate: 2026-12-06\nafter");
        super::set_common_binaries(&mut text, "git: /usr/bin/git");
        assert_eq!(
            text,
            "before\nCommon binaries: git: /usr/bin/git\nDate: 2026-12-06\nafter"
        );
    }

    #[test]
    fn set_common_binaries_is_a_noop_without_both_markers() {
        for original in [
            "before\nDate: 2026-12-06",
            "before\nCommon binaries: stale\nafter",
        ] {
            let mut text = String::from(original);
            super::set_common_binaries(&mut text, "git: /usr/bin/git");
            assert_eq!(text, original);
        }
    }

    #[test]
    fn binaries_line_uses_executables_and_realpaths_the_directory() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        use std::time::{SystemTime, UNIX_EPOCH};

        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "scarlett-common-binaries-{}-{suffix}",
            std::process::id()
        ));
        let real_dir = root.join("real");
        let alias = root.join("alias");
        std::fs::create_dir_all(&real_dir).unwrap();
        symlink(&real_dir, &alias).unwrap();
        let git = real_dir.join("git");
        std::fs::write(&git, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        let node = real_dir.join("node");
        std::fs::write(&node, b"not executable").unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o644)).unwrap();

        let line = super::binaries_line(Some(alias.as_os_str()));
        let expected_git = std::fs::canonicalize(&real_dir)
            .map(|dir| dir.join("git"))
            .unwrap();
        assert!(line.contains(&format!("git: {}", expected_git.display())));
        assert!(line.contains("node: not found"));
        assert_eq!(line.split(", ").count(), super::COMMON_BINARIES.len());
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
#[path = "factory-scarlett-api-agent-tools-mounted-tests.rs"]
mod agent_tools_mounted_tests;

#[cfg(test)]
#[path = "factory-scarlett-api-agents-mounted-tests.rs"]
mod agent_reads_mounted_tests;
