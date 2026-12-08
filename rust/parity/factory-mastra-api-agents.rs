//! Contract sources: `agents-BahA1CGQ.js:1073-1240`, `tools-B7fo5-OU.js:103-180`,
//! `tools-B7fo5-OU.js:230-255`, `agents-BahA1CGQ.js:3567-3604`,
//! `plans-Bd8sjRNg.js:18-53`, `agents-F3VR5Dkn.js:287-325,421-445,921-924`,
//! `agents-BahA1CGQ.js:3466-3509`.
//! Agent body: `agents-F3VR5Dkn.js:447-455,569-574,676-751,756-762`;
//! validation: `agents-BahA1CGQ.js:245-247,1372-1378,1429-1435`.
//! Tool execution: `tools-B7fo5-OU.js:183-227`; pure agent listing:
//! `@mastra/code-sdk/dist/tools/workflows/list-available-agents.js:9-26`.
//! Tool truthiness validation: `utils-D3t571cY.js:85-91`.
//! Voice fallback/error: `agents-F3VR5Dkn.js:297-312,431-444`,
//! `@mastra/code-sdk/dist/agents/model.js:371-374`; auth: `@mastra/factory/dist/local-auth.js:8-27`,
//! `@mastra/factory/dist/auth.js:657-684`.
//! Native, side-effect-free Mastra agent/tool registry reads and local catalog execution.

use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::sync::OnceLock;

use super::factory_request_gate;
use super::{Original, native_json, original};
use super::factory_mastra_api_builder::plain_not_found;
use mastra_contracts::v8_json_diagnostic::json_parse_error;

const REGISTRY: &str = include_str!("factory-mastra-registry.json");
const PROVIDER_REGISTRY: &str = include_str!("factory-mastra-provider-registry.json");
/// The compiled-in registry snapshot, parsed once. The unit test `registry_snapshot_parses` pins
/// that the embedded JSON is valid, so the `Null` fallback is unreachable in a built binary.
static REGISTRY_SNAPSHOT: std::sync::LazyLock<Value> =
    std::sync::LazyLock::new(|| serde_json::from_str(REGISTRY).unwrap_or(Value::Null));
/// Registry views that carry each agent's resolved instructions.
const INSTRUCTION_VIEWS: [&str; 3] = ["agents", "partialAgents", "agentDetails"];
const COMMON_BINARIES: [&str; 20] = [
    "python", "python3", "node", "npm", "pnpm", "yarn", "bun", "git", "rg", "fd", "fdfind", "curl",
    "wget", "docker", "make", "gcc", "g++", "go", "rustc", "cargo",
];
static COMMON_BINARIES_LINE: OnceLock<String> = OnceLock::new();

/// The generated registry, with each agent prompt dated today.
///
/// The snapshot freezes its generation day into the prompt's `Date: YYYY-MM-DD` line; the
/// original renders that line per request from the UTC date
/// (`@mastra/code-sdk/dist/agents/instructions.js:44`).
pub(super) fn registry() -> Value {
    let mut registry = REGISTRY_SNAPSHOT.clone();
    let today = chrono::Utc::now().date_naive().to_string();
    let binaries = common_binaries_line();
    for view in INSTRUCTION_VIEWS {
        let Some(agents) = registry.get_mut(view).and_then(Value::as_object_mut) else {
            continue;
        };
        for agent in agents.values_mut() {
            if let Some(Value::String(instructions)) = agent.get_mut("instructions") {
                date_prompt(instructions, &today);
                set_common_binaries(instructions, binaries);
            }
        }
    }
    registry
}

/// Resolves common executable locations once per process.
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

/// Rewrites the prompt's `Date: YYYY-MM-DD` line to `today`, leaving any other text alone.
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

#[allow(dead_code)] // Used by the schedule-run and stored-agents modules.
pub(super) fn agent_is_registered(agent_id: &str) -> bool {
    registry()
        .get("agents")
        .and_then(|map| map.get(agent_id))
        .is_some()
}

/// Whether the original's `getMemory()` throws for this agent when the schedule worker calls it
/// with no tenant, recorded and checked in as `factory-mastra-registry.json`.
pub(super) fn agent_memory_resolution_threw(agent_id: &str) -> bool {
    registry()
        .get("memoryResolution")
        .and_then(|map| map.get(agent_id))
        .and_then(Value::as_str)
        == Some("threw")
}

fn not_found(message: String, request: &Request) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": message}),
        request.headers(),
    )
}
fn route_gate_failure(request: &Request) -> Option<Response> {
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

fn string_schema_issue(field: &str, value: Option<&Value>) -> Option<Value> {
    let received = match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => return None,
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    };
    Some(json!({
        "field": field,
        "message": format!("Invalid input: expected string, received {received}")
    }))
}

fn optional_string_schema_issue(field: &str, value: Option<&Value>) -> Option<Value> {
    value.and_then(|_| string_schema_issue(field, value))
}

fn json_type_name(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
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

fn validate_versions(body: &serde_json::Map<String, Value>) -> Vec<Value> {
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

fn validate_legacy_fields(body: &serde_json::Map<String, Value>, legacy: bool) -> Vec<Value> {
    if !legacy {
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

fn validate_agent_body_value(payload: &Value, legacy: bool) -> Vec<Value> {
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
        validate_legacy_fields(body, legacy),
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
    legacy: bool,
    headers: &HeaderMap,
) -> Result<(), Response> {
    let issues = validate_agent_body_value(payload, legacy);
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

#[allow(dead_code)] // Used by the parallel StoredResourcesApi generate/stream routes.
pub(super) async fn validate_agent_execution_body(
    request: Request,
) -> Result<(Request, Value), Response> {
    let (request, payload) = parse_agent_execution_request(request).await?;
    validate_agent_execution_value(&payload, false, request.headers())?;
    Ok((request, payload))
}

#[allow(dead_code)] // Used by the parallel StoredResourcesApi legacy generate/stream routes.
pub(super) async fn validate_agent_legacy_execution_body(
    request: Request,
) -> Result<(Request, Value), Response> {
    let (request, payload) = parse_agent_execution_request(request).await?;
    validate_agent_execution_value(&payload, true, request.headers())?;
    Ok((request, payload))
}

#[allow(dead_code)] // Applied after effective context/body IDs are resolved in the legacy routes.
pub(super) fn validate_agent_legacy_memory_pair(
    has_thread_id: bool,
    has_resource_id: bool,
    headers: &HeaderMap,
) -> Option<Response> {
    (has_thread_id != has_resource_id).then(|| {
        native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Both threadId or resourceId must be provided"}),
            headers,
        )
    })
}

/// `normalizeQueryParams`: a repeated key becomes the array of its values, and `key[child]=v`
/// pairs without a plain `key` become that key's JSON object.
fn normalized_query(request: &Request) -> serde_json::Map<String, Value> {
    let mut plain: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut bracketed: std::collections::BTreeMap<String, serde_json::Map<String, Value>> =
        std::collections::BTreeMap::new();
    let raw = request.uri().query().unwrap_or_default();
    for (key, value) in form_urlencoded::parse(raw.as_bytes()) {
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
                Ok([single]) => Value::String(single),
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

/// `^([^[]+)\[([^\]]+)\]$`: the parent and child of a bracketed query key.
fn bracket_key(key: &str) -> Option<(&str, &str)> {
    let (parent, rest) = key.split_once('[')?;
    let child = rest.strip_suffix(']')?;
    (!parent.is_empty() && !child.is_empty() && !child.contains(']')).then_some((parent, child))
}

/// The 400 for query parameters that fail the original's schema, or `None` when they pass.
fn invalid_query(issues: Vec<Value>, request: &Request) -> Option<Response> {
    (!issues.is_empty()).then(|| {
        native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid query parameters", "issues": issues}),
            request.headers(),
        )
    })
}

/// Answers when a compiled-in registry snapshot fails to parse.
fn snapshot_unavailable(request: &Request) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "Internal server error."}),
        request.headers(),
    )
}

pub(super) async fn list_agents(request: Request) -> Response {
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
    let agents = registry().get(key).cloned().unwrap_or_default();
    native_json(StatusCode::OK, agents, request.headers())
}
/// Mirrors `agents-BahA1CGQ.js:1476-1511` using the shipped provider registry.
pub(super) async fn list_agent_providers(request: Request) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let Some(providers_response) = provider_listing() else {
        return snapshot_unavailable(&request);
    };
    native_json(StatusCode::OK, providers_response, request.headers())
}

/// `@mastra/core/dist/provider-registry.json`, parsed once.
static PROVIDERS: std::sync::LazyLock<Option<Value>> =
    std::sync::LazyLock::new(|| serde_json::from_str::<Value>(PROVIDER_REGISTRY).ok());

/// The `models.dev` gateway's provider config for `provider`, as mastra's `ModelsDevGateway` keeps it.
pub(super) fn models_dev_provider(provider: &str) -> Option<&'static Value> {
    PROVIDERS
        .as_ref()?
        .get("providers")?
        .get(provider)
        .filter(|config| config.get("gateway").and_then(Value::as_str) == Some("models.dev"))
}

fn provider_listing() -> Option<Value> {
    let providers = PROVIDERS.as_ref()?.get("providers")?.as_object()?;
    if matches!(
        std::env::var("AUTO_BLOCK_EXTERNAL_PROVIDERS").as_deref(),
        Ok("true" | "1")
    ) {
        return Some(json!({"providers": []}));
    }
    let gateway = gateway_listing_entry(providers.get("openrouter")?)?;
    let providers = providers
        .iter()
        .map(|(id, provider)| provider_listing_entry(id, provider))
        .chain(std::iter::once(gateway))
        .collect::<Vec<_>>();
    Some(json!({"providers": providers}))
}

fn gateway_listing_entry(openrouter: &Value) -> Option<Value> {
    let provider = json!({
        "apiKeyEnvVar": "MASTRA_GATEWAY_API_KEY",
        "docUrl": "https://mastra.ai/docs/gateway",
        "modelReleaseDates": openrouter.get("modelReleaseDates")?,
        "models": openrouter.get("models")?,
        "name": "Gateway"
    });
    Some(provider_listing_entry("mastra", &provider))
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

/// Original `c.req.json()` failure: the V8 SyntaxError text for the body, as the stored
/// routes report it.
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

/// Zod's root-object failure for a JSON body that parsed to a non-object value.
pub(super) fn root_not_object(payload: &Value, headers: &axum::http::HeaderMap) -> Response {
    let received = match payload {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    };
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": [{"field": "root", "message": format!("Invalid input: expected object, received {received}")}]}),
        headers,
    )
}

/// Validates the enhancer body and returns Scarlett's missing-controller model-selection failure.
pub(super) async fn enhance_instructions(
    Path(_agent_id): Path<String>,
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
        return plain_not_found(request.headers());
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
    let payload = if bytes.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(payload) => payload,
            Err(error) => return malformed_json(&bytes, &error, request.headers()),
        }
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
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "No model available: this run started without a controller session context, so no model selection could be resolved."}),
        request.headers(),
    )
}

pub(super) async fn execute_tool(
    State(original): State<Original>,
    Path(tool_id): Path<String>,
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
        return plain_not_found(request.headers());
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
    let payload = if bytes.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(payload) => payload,
            Err(error) => return malformed_json(&bytes, &error, request.headers()),
        }
    };
    let Some(object) = payload.as_object() else {
        return root_not_object(&payload, request.headers());
    };
    let Some(data) = object.get("data") else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "data", "message": "data is required"}]}),
            request.headers(),
        );
    };
    if data.is_null()
        || data.as_bool() == Some(false)
        || data.as_str() == Some("")
        || data.as_f64() == Some(0.0)
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Argument \"data\" is required"}),
            request.headers(),
        );
    }
    if tool_id == "view" {
        if let Some(response) = super::factory_mastra_api_agents_view::execute(data, request.headers()) {
            return response;
        }
    }
    if tool_id != "list-available-agents" {
        return original::proxy(State(original), request).await;
    }
    native_json(
        StatusCode::OK,
        available_agents_payload(),
        request.headers(),
    )
}

/// The `list-available-agents` tool's result: every agent but `workflow-builder`.
///
/// The original maps `description: a?.description`, reading the public
/// `description` property. Mastra's `Agent` keeps its description in a private
/// `#description` field, so that property is `undefined` for every registered
/// agent and `JSON.stringify` drops the key. The registry's `description` is
/// the `getDescription()` value, so it must not be emitted here.
pub(super) fn available_agents_payload() -> Value {
    let agents = registry()
        .get("agents")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let agents = agents
        .iter()
        .filter(|(id, _)| id.as_str() != "workflow-builder")
        .map(|(id, _)| {
            json!({
                "id": id,
                "outputShape": "Default: { text: string }. An entry-level outputSchema produces that schema instead."
            })
        })
        .collect::<Vec<_>>();
    json!({"agents": agents})
}

pub(super) async fn get_agent(Path(agent_id): Path<String>, request: Request) -> Response {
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
    let registry = registry();
    let Some(agent) = registry
        .get("agentDetails")
        .and_then(|agents| agents.get(&agent_id))
        .cloned()
    else {
        return not_found(format!("Agent with id {agent_id} not found"), &request);
    };
    native_json(StatusCode::OK, agent, request.headers())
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
    Path((agent_id, tool_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let registry = registry();
    let Some(agent) = registry
        .get("agentDetails")
        .and_then(|agents| agents.get(&agent_id))
        .cloned()
    else {
        return not_found(format!("Agent with id {agent_id} not found"), &request);
    };
    let Some(tool) = agent
        .get("tools")
        .and_then(Value::as_object)
        .and_then(|tools| {
            tools
                .values()
                .find(|tool| tool.get("id").and_then(Value::as_str) == Some(tool_id.as_str()))
        })
    else {
        return not_found("Tool not found".to_owned(), &request);
    };
    native_json(StatusCode::OK, tool.clone(), request.headers())
}

pub(super) async fn get_agent_skill(
    Path((agent_id, skill_name)): Path<(String, String)>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let registry = registry();
    if registry
        .get("agents")
        .and_then(|agents| agents.get(&agent_id))
        .is_none()
    {
        return not_found(format!("Agent with id {agent_id} not found"), &request);
    }
    let requested_path = super::query_pairs(&request).and_then(|pairs| {
        pairs
            .into_iter()
            .find_map(|(key, value)| (key == "path").then(|| value.into_owned()))
    });
    let identifier = requested_path.as_deref().unwrap_or(&skill_name);
    let Some(skill) = registry
        .get("agentSkills")
        .and_then(|skills| skills.get(&agent_id))
        .and_then(Value::as_object)
        .and_then(|skills| {
            skills.get(identifier).or_else(|| {
                skills
                    .values()
                    .find(|skill| skill.get("path").and_then(Value::as_str) == Some(identifier))
            })
        })
    else {
        return not_found(format!("Skill \"{identifier}\" not found"), &request);
    };
    native_json(StatusCode::OK, skill.clone(), request.headers())
}

pub(super) async fn get_agent_plan(
    State(original): State<Original>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let query = normalized_query(&request);
    let issues = optional_execution_enum_issue(
        "status",
        query.get("status"),
        &["draft", "published"],
    )
    .into_iter()
    .chain(optional_string_schema_issue(
        "versionId",
        query.get("versionId"),
    ))
    .chain(string_schema_issue("path", query.get("path")))
    .collect();
    if let Some(response) = invalid_query(issues, &request) {
        return response;
    }
    let registry = registry();
    let Some(agent) = registry
        .get("agents")
        .and_then(|agents| agents.get(&agent_id))
    else {
        return not_found(format!("Agent with id {agent_id} not found"), &request);
    };
    // The installed plan route checks for submit_plan before validating the path or resolving the workspace.
    let has_plan_capability = agent
        .get("tools")
        .and_then(Value::as_object)
        .is_some_and(|tools| {
            tools
                .values()
                .any(|tool| tool.get("id").and_then(Value::as_str) == Some("submit_plan"))
        });
    if !has_plan_capability {
        return not_found("Plan capability not found".to_owned(), &request);
    }
    if let Some(root) = plan_workspace_root(agent) {
        let path = query.get("path").and_then(Value::as_str).unwrap_or_default();
        return read_plan_file(&root, path, request.headers()).await;
    }
    original::proxy(State(original), request).await
}

/// Workspace root a plan read is confined to, from the agent's registry entry. Agents without
/// one keep the original route.
fn plan_workspace_root(agent: &Value) -> Option<std::path::PathBuf> {
    agent
        .get("workspace")
        .and_then(|workspace| workspace.get("basePath"))
        .and_then(Value::as_str)
        .map(std::path::PathBuf::from)
}

/// Original `isPlanPath`: a relative `.md` path with no root, `..`, or `.` components.
fn is_plan_path(path: &str) -> bool {
    path.ends_with(".md")
        && std::path::Path::new(path)
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
}

async fn read_plan_file(root: &std::path::Path, path: &str, headers: &HeaderMap) -> Response {
    if !is_plan_path(path) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid plan path"}),
            headers,
        );
    }
    let canonical_root = match tokio::fs::canonicalize(root).await {
        Ok(canonical_root) => canonical_root,
        Err(error) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": error.to_string()}),
                headers,
            );
        }
    };
    let resolved = match tokio::fs::canonicalize(canonical_root.join(path)).await {
        Ok(resolved) => resolved,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": format!("Plan file \"{path}\" not found")}),
                headers,
            );
        }
        Err(error) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": error.to_string()}),
                headers,
            );
        }
    };
    if !resolved.starts_with(&canonical_root) {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": format!("Permission denied: access on {path}")}),
            headers,
        );
    }
    match tokio::fs::read_to_string(&resolved).await {
        Ok(content) => native_json(
            StatusCode::OK,
            json!({"path": path, "content": content}),
            headers,
        ),
        Err(error) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": error.to_string()}),
            headers,
        ),
    }
}

pub(super) async fn get_agent_speakers(
    State(original): State<Original>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let registry = registry();
    if registry
        .get("agents")
        .and_then(|agents| agents.get(&agent_id))
        .is_none()
    {
        return not_found(format!("Agent with id {agent_id} not found"), &request);
    }
    if registry
        .get("voiceConfigured")
        .and_then(|voices| voices.get(&agent_id))
        .and_then(Value::as_bool)
        == Some(true)
    {
        // Configured voice providers may call external services; preserve the original route for that branch.
        return original::proxy(State(original), request).await;
    }
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "No model available: this run started without a controller session context, so no model selection could be resolved."}),
        request.headers(),
    )
}

pub(super) async fn get_agent_listener(
    State(original): State<Original>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let registry = registry();
    if registry
        .get("agents")
        .and_then(|agents| agents.get(&agent_id))
        .is_none()
    {
        return not_found("Agent not found".to_owned(), &request);
    }
    if registry
        .get("voiceConfigured")
        .and_then(|voices| voices.get(&agent_id))
        .and_then(Value::as_bool)
        == Some(true)
    {
        return original::proxy(State(original), request).await;
    }
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "No model available: this run started without a controller session context, so no model selection could be resolved."}),
        request.headers(),
    )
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
        let registry = super::registry();
        let after = format!("\nDate: {}\n", chrono::Utc::now().date_naive());
        for view in super::INSTRUCTION_VIEWS {
            let instructions = registry
                .pointer(&format!("/{view}/code-agent/instructions"))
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

    #[tokio::test]
    async fn plan_read_matches_recorded_oracle_cases() {
        use serde_json::json;
        use std::os::unix::fs::symlink;
        use std::time::{SystemTime, UNIX_EPOCH};

        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let base = std::env::temp_dir().join(format!(
            "scarlett-plan-read-{}-{suffix}",
            std::process::id()
        ));
        let workspace = base.join("ws");
        let plans = workspace.join(".mastracode/plans");
        let outside = base.join("outside");
        std::fs::create_dir_all(plans.join("sub")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(plans.join("feature.md"), "# Feature plan\n\n- step one\n").unwrap();
        std::fs::write(plans.join("sub/deep.md"), "# Deep plan\n").unwrap();
        std::fs::write(outside.join("secret.md"), "secret\n").unwrap();
        symlink(outside.join("secret.md"), plans.join("escape.md")).unwrap();
        symlink(&outside, plans.join("escdir")).unwrap();

        let cases = [
            (
                ".mastracode/plans/feature.md",
                200,
                json!({"path": ".mastracode/plans/feature.md", "content": "# Feature plan\n\n- step one\n"}),
            ),
            (
                ".mastracode/plans/sub/deep.md",
                200,
                json!({"path": ".mastracode/plans/sub/deep.md", "content": "# Deep plan\n"}),
            ),
            ("../outside/secret.md", 400, json!({"error": "Invalid plan path"})),
            ("../nope.md", 400, json!({"error": "Invalid plan path"})),
            ("/etc/passwd.md", 400, json!({"error": "Invalid plan path"})),
            (".mastracode/plans/feature.txt", 400, json!({"error": "Invalid plan path"})),
            (
                ".mastracode/plans/nope.md",
                404,
                json!({"error": "Plan file \".mastracode/plans/nope.md\" not found"}),
            ),
            (
                ".mastracode/plans/escape.md",
                500,
                json!({"error": "Permission denied: access on .mastracode/plans/escape.md"}),
            ),
            (
                ".mastracode/plans/escdir/secret.md",
                500,
                json!({"error": "Permission denied: access on .mastracode/plans/escdir/secret.md"}),
            ),
        ];
        let headers = axum::http::HeaderMap::new();
        for (path, status, expected) in cases {
            let response = super::read_plan_file(&workspace, path, &headers).await;
            assert_eq!(response.status().as_u16(), status, "status for {path}");
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body, expected, "body for {path}");
        }
        std::fs::remove_dir_all(base).unwrap();
    }
}
