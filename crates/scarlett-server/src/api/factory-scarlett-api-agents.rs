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
#[path = "factory-agent-detail.rs"]
mod detail;
#[path = "factory-agent-direct-inbox.rs"]
mod direct_inbox;
#[path = "factory-agent-listing.rs"]
mod listing;
#[path = "factory-agent-provider-listing.rs"]
mod provider_listing;
#[path = "factory-agent-save-workflow.rs"]
mod save_workflow;
#[path = "factory-agent-tool-calls.rs"]
mod tool_calls;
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

use super::parity::mastra::stored_scope::StoredScope;
use detail::agent_detail;
pub(super) use detail::{get_agent, get_agent_plan};
pub(super) use listing::{list_agents, list_agents_light};
pub(super) use provider_listing::list_agent_providers;
pub(super) use tool_calls::{
    BuilderResolver, BuilderStore, builder_name, execute_agent_tool, execute_tool, get_agent_tool,
    get_tool, list_tools, listing_name,
};

#[path = "factory-agent-builtins.rs"]
mod builtins;
#[path = "factory-agent-serialized-read.rs"]
mod serialized_read;
const AGENT_BODY_LIMIT: usize = 4_718_592;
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
    parse_agent_execution_request_with_limit(request, 1_048_576, false).await
}

async fn parse_agent_execution_request_with_limit(
    request: Request,
    limit: usize,
    capped: bool,
) -> Result<(Request, Value), Response> {
    let (parts, body) = request.into_parts();
    let headers = parts.headers.clone();
    let bytes = axum::body::to_bytes(body, limit).await.map_err(|_| {
        if capped {
            native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Request body too large"}),
                &headers,
            )
        } else {
            native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "body", "message": "Invalid request body"}]}),
                &headers,
            )
        }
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

pub(super) async fn validate_capped_agent_execution_body(
    request: Request,
    limit: usize,
) -> Result<(Request, Value), Response> {
    let (request, payload) = parse_agent_execution_request_with_limit(request, limit, true).await?;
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
                super::factory_scarlett_api_stored_resources::requested_project(request.headers()),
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
    native_json(StatusCode::OK, agents, request.headers())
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

pub(super) fn provider_listing() -> Option<Value> {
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
    let agent = match agent_detail(&storage, &scope, &agent_id, &serde_json::Map::new()).await {
        Ok(Some(agent)) => agent,
        Ok(None) => return not_found(format!("Agent with id {agent_id} not found"), &request),
        Err(_) => return snapshot_unavailable(&request),
    };
    use super::factory_scarlett_api_agent_generate::enhance;
    let models = match models.candidates(&scope, &agent_id, &agent).await {
        Ok(models) => models,
        Err(error) => {
            tracing::error!(%error, "agent model selection read failed");
            return snapshot_unavailable(&request);
        }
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
    match enhance::execute(
        &storage,
        &auth.user_id,
        &models,
        object["instructions"].as_str().unwrap_or_default(),
        object["comment"].as_str().unwrap_or_default(),
        request.headers(),
        &tenant,
    )
    .await
    {
        Ok(body) => native_json(StatusCode::OK, body, request.headers()),
        Err(response) => response,
    }
}

#[path = "factory-agent-skill-read.rs"]
mod skill_read;
pub(super) use skill_read::get_agent_skill;

#[path = "factory-agent-plan-file.rs"]
mod agent_plan_file;

#[cfg(test)]
#[path = "factory-scarlett-api-agent-tools-mounted-tests.rs"]
mod agent_tools_mounted_tests;

#[cfg(test)]
#[path = "factory-scarlett-api-agents-mounted-tests.rs"]
mod agent_reads_mounted_tests;

#[cfg(test)]
#[path = "factory-scarlett-api-agents-tests.rs"]
mod tests;
