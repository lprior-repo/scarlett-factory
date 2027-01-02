#[path = "e2e_api/agent_streams.rs"]
mod agent_streams;

#[path = "e2e_api/agent_surface/mod.rs"]
mod agent_surface;

#[path = "e2e_api/bodies.rs"]
mod bodies;

#[path = "e2e_api/cases.rs"]
mod cases;

#[path = "e2e_api/contracts.rs"]
mod contracts;

#[path = "e2e_api/coverage.rs"]
mod coverage;

#[path = "e2e_api/costs.rs"]
mod costs;

#[path = "e2e_api/data_surface/mod.rs"]
mod data_surface;

#[path = "e2e_api/body_assertions.rs"]
mod body_assertions;

#[allow(dead_code)]
#[path = "e2e_support/mod.rs"]
mod e2e_support;

#[path = "e2e_api/run_api.rs"]
mod run_api;

#[path = "e2e_api/fire_crash.rs"]
mod fire_crash;

#[path = "e2e_api/flows/mod.rs"]
mod flows;

#[path = "e2e_api/isolation.rs"]
mod isolation;

#[path = "e2e_api/journeys.rs"]
mod journeys;

#[path = "e2e_api/run_artifacts.rs"]
mod run_artifacts;

#[path = "e2e_api/run_controls.rs"]
mod run_controls;


#[path = "e2e_api/run_lineage.rs"]
mod run_lineage;

#[path = "e2e_api/run_models.rs"]
mod run_models;

#[path = "e2e_api/run_projection.rs"]
mod run_projection;

#[path = "e2e_api/run_reads.rs"]
mod run_reads;

#[path = "e2e_api/safety.rs"]
mod safety;

#[path = "e2e_api/schedules.rs"]
mod schedules;

#[path = "e2e_api/sockets.rs"]
mod sockets;

#[path = "e2e_api/stored_surface/mod.rs"]
mod stored_surface;

#[path = "e2e_api/v1_misc/mod.rs"]
mod v1_misc;

#[path = "e2e_api/web_surface/mod.rs"]
mod web_surface;

#[path = "e2e_api/webfs.rs"]
mod webfs;


use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use e2e_support::{Call, Caller, Stack};
use serde_json::{Value, json};
use uuid::Uuid;

const REGISTRY: &str = include_str!("../src/api/http/route-registry-api.generated.rs");
const OPERATIONS: &str = include_str!("../src/api/contract/operations.rs");
const STREAM_WINDOW: Duration = Duration::from_secs(5);
const DB_GATE: &str =
    "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Public,
    Read,
    Write,
    Stream,
    External,
    Upstream501(&'static str),
}

pub fn normalize(path: &str) -> String {
    path.split('/')
        .map(|part| {
            if part.starts_with(':') || part.starts_with('{') {
                "*"
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn quoted<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let start = line.find(key)? + key.len();
    let rest = line.get(start..)?;
    rest.get(..rest.find('"')?)
}

fn expand(method: &str) -> Vec<String> {
    if method == "ALL" {
        vec!["GET".to_owned(), "POST".to_owned()]
    } else {
        vec![method.to_owned()]
    }
}

pub fn registered_operations() -> BTreeMap<(String, String), String> {
    let mut found = BTreeMap::new();
    let mut method = None;
    for line in REGISTRY.lines() {
        if let Some(value) = quoted(line, "method: \"") {
            method = Some(value);
        }
        if let (Some(path), Some(value)) = (quoted(line, "path: \""), method) {
            for verb in expand(value) {
                found.insert((verb, normalize(path)), format!("{value} {path}"));
            }
            method = None;
        }
    }
    let (mut name, mut verb, mut target) = (None, None, None);
    for line in OPERATIONS.lines() {
        name = quoted(line, "operation: \"").or(name);
        verb = quoted(line, "method: \"").or(verb);
        target = quoted(line, "path: \"").or(target);
        if line.contains("body_limit:") {
            if let (Some(name), Some(verb), Some(target)) = (name, verb, target) {
                for item in expand(verb) {
                    found.insert((item, normalize(target)), format!("{name} {verb} {target}"));
                }
            }
            (name, verb, target) = (None, None, None);
        }
    }
    found
}

#[test]
fn every_registered_operation_has_a_case() {
    let registered = registered_operations();
    assert!(
        registered.len() > 700,
        "registry parsed: {}",
        registered.len()
    );
    let covered: BTreeSet<(String, String)> = cases::CASES
        .iter()
        .map(|(method, path, _)| ((*method).to_owned(), normalize(path)))
        .collect();
    let missing: Vec<&String> = registered
        .iter()
        .filter(|(key, _)| !covered.contains(*key))
        .map(|(_, label)| label)
        .collect();
    assert!(
        missing.is_empty(),
        "operations without an e2e case:\n{}",
        missing
            .iter()
            .map(|label| label.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
    let stale: Vec<String> = covered
        .iter()
        .filter(|key| !registered.contains_key(*key))
        .map(|(method, path)| format!("{method} {path}"))
        .collect();
    assert!(
        stale.is_empty(),
        "cases for unregistered operations:\n{}",
        stale.join("\n")
    );
}

pub fn fill(path: &str, value: &str) -> String {
    path.split('/')
        .map(|part| {
            if part.starts_with(':') || part.starts_with('{') {
                value
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn write_body(method: &str, template: &str) -> Option<Value> {
    let path = normalize(template);
    bodies::body(method, &path).or_else(|| flows::body(method, &path))
}

pub fn still_empty() -> Vec<String> {
    cases::CASES
        .iter()
        .filter(|(method, path, kind)| {
            matches!(method, &"POST" | &"PUT" | &"PATCH")
                && matches!(kind, Kind::Write | Kind::Stream)
                && bodies::body(method, &normalize(path)).is_none()
                && flows::body(method, &normalize(path)).is_none()
        })
        .map(|(method, path, _)| format!("{method} {path}"))
        .collect()
}

#[test]
fn every_write_has_a_real_body_or_an_explicit_empty_body_step() {
    let open: Vec<String> = still_empty()
        .into_iter()
        .filter(|label| {
            let (method, path) = label.split_once(' ').unwrap_or_default();
            !flows::no_body(method, path) && !flows::empty_json(method, path)
        })
        .collect();
    assert!(
        open.is_empty(),
        "{} write operations have no real body or explicit no-body flow step:\n{}",
        open.len(),
        open.join("\n")
    );
}

enum Expected {
    Json(u16),
    Html,
    Event,
    Error(u16, &'static str, String),
}

fn expected(method: &str, path: &str, id: &str) -> anyhow::Result<Expected> {
    use Expected::{Error, Event, Html, Json};
    let not_found = |message: &str| Error(404, "/error", message.to_owned());
    let run_api_missing = |message: &str| Error(404, "/errors/0/detail", message.to_owned());
    Ok(match (method, path) {
        ("GET", "/swagger-ui") => Html,
        ("POST", "/web/factory/projects") => Json(201),
        (_, route) if route.starts_with("/web/factory/projects/*") => not_found("Project not found"),
        ("DELETE", "/api/v1/auth/sessions/*") => run_api_missing("Auth session not found."),
        ("POST", "/api/v1/providers/*/credentials/test") => run_api_missing(&format!("Provider not found: {id}")),
        ("GET" | "DELETE", "/api/v1/environments/*") => run_api_missing(&format!("environment not found: {id}")),
        ("GET" | "DELETE", "/api/v1/mcp-servers/*") => run_api_missing(&format!("mcp server not found: {id}")),
        ("GET" | "DELETE", "/api/v1/automations/*") => run_api_missing(&format!("automation not found: {id}")),
        (_, "/api/v1/variables/*") => Error(400, "/errors/0/detail", "invalid variable name".into()),
        (_, "/api/agent-builder/*") => Error(400, "/error", format!("Invalid agent-builder action: {id}. Valid actions are: merge-template, workflow-builder")),
        (_, route) if route.starts_with("/api/agent-builder/*/") => {
            match route.rsplit('/').next() {
                Some("stream" | "stream-legacy" | "start" | "observe" | "observe-stream-legacy"
                    | "resume" | "resume-async" | "resume-no-wait" | "resume-stream") => {
                    Error(400, "/issues/0/field", "runId".into())
                }
                _ => Error(400, "/error", format!("Invalid agent-builder action: {id}")),
            }
        }
        (_, "/api/stored/agents/*") => not_found(&format!("Stored agent with id {id} not found")),
        (_, "/api/stored/skills/*") => not_found(&format!("Stored skill with id {id} not found")),
        (_, "/api/stored/workspaces/*") => not_found(&format!("Stored workspace with id {id} not found")),
        (_, "/api/stored/scorers/*") => not_found(&format!("Stored scorer definition with id {id} not found")),
        (_, "/api/stored/prompt-blocks/*") => not_found(&format!("Stored prompt block with id {id} not found")),
        (_, "/api/stored/mcp-clients/*") => not_found(&format!("Stored MCP client with id {id} not found")),
        ("GET", "/api/channels/platforms") => Json(200),
        ("GET", "/api/channels/*/installations")
        | ("POST", "/api/channels/*/connect" | "/api/channels/*/*/disconnect" | "/api/channels/*/*/reconcile") => {
            not_found(&format!("Channel {id:?} is not registered. Available: none"))
        }
        ("POST", "/api/vault/requests/submit") => Error(501, "/operation", "SUBMIT_VAULT_REQUEST_ROUTE".into()),
        ("GET", "/api/v1/attach" | "/api/background-tasks/stream") => Event,
        (_, route) if route.starts_with("/api/vector/*/") => not_found(&format!("Vector with name {id} not found")),
        ("POST", "/api/v1/runs" | "/api/v1/mcp-servers" | "/api/v1/workflow-versions") => Json(201),
        ("POST", "/api/v1/environments" | "/api/v1/automations") => Json(201),
        (_, "/api/v1/runs/*/pair") if method == "GET" => Json(200),
        (_, route) if route.starts_with("/api/v1/runs/*/pair") => {
            Error(501, "/errors/0/code", "pair_unsupported".to_owned())
        }
        (_, route) if route.starts_with("/api/v1/runs/*") => run_api_missing("Run not found."),
        (_, route) if route.starts_with("/api/v1/sessions/*") => run_api_missing("Session not found."),
        (_, route) if route.starts_with("/api/datasets/*") => not_found("Dataset not found"),
        (_, route) if route.starts_with("/api/schedules/*") => not_found("Schedule not found"),
        (_, route) if route.starts_with("/api/workflows/*") => not_found("Workflow not found"),
        (_, "/api/.well-known/*/agent-card.json" | "/api/a2a/*") => {
            not_found(&format!("Agent with id {id} not found"))
        }
        (_, route) if route.starts_with("/api/agents/*") => {
            not_found(&format!("Agent with id {id} not found"))
        }
        (_, route) if route.starts_with("/api/memory/network/") => Json(200),
        ("PUT", "/web/config/om/observe-attachments") => Json(200),
        ("POST", "/api/workflows/events") => Json(200),
        ("GET", "/api/v1/health" | "/api/v1/openapi.json" | "/api/v1/system/info"
            | "/api/v1/system/resources" | "/api/v1/system/integrations" | "/api/v1/system/df"
            | "/api/v1/system/repair/runs" | "/api/v1/settings") => Json(200),
        ("POST", "/api/v1/system/prune/runs") => Json(200),
        _ => anyhow::bail!("unclassified sweep operation: {method} {path}"),
    })
}

impl Expected {
    fn check_headers(&self, response: &rig_reqwest::reqwest::Response) -> anyhow::Result<()> {
        let (status, mime) = match self {
            Self::Json(status) | Self::Error(status, _, _) => (*status, "application/json"),
            Self::Html => (200, "text/html"),
            Self::Event => (200, "text/event-stream"),
        };
        let actual = response.status().as_u16();
        anyhow::ensure!(actual == status, "expected {status}, got {actual}");
        let content = response.headers().get("content-type")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next());
        anyhow::ensure!(content.is_some_and(|value| value.trim().eq_ignore_ascii_case(mime)),
            "expected {mime}, got {content:?}");
        Ok(())
    }

    fn check_body(&self, call: &Call, path: &str) -> anyhow::Result<()> {
        match self {
            Self::Error(_, pointer, message) => {
                anyhow::ensure!(call.json.pointer(pointer).and_then(Value::as_str) == Some(message.as_str()),
                    "expected {pointer} = {message:?}");
            }
            Self::Event => {
                if path == "/api/background-tasks/stream" {
                    anyhow::ensure!(call.text.contains("background-task-suspended")
                        && call.text.contains("sweep-task"), "missing scoped task snapshot");
                }
                let data = call.text.lines().find_map(|line| line.strip_prefix("data:"))
                    .ok_or_else(|| anyhow::anyhow!("missing SSE data"))?;
                let event: Value = serde_json::from_str(data.trim())?;
                anyhow::ensure!(event.is_object() && event.get("error").is_none()
                    && event["type"] != "error", "invalid SSE event");
            }
            Self::Html => anyhow::ensure!(call.text.contains("<html"), "missing HTML document"),
            Self::Json(_) => {
                anyhow::ensure!(!call.json.is_null() && call.json.get("error").is_none(), "expected JSON success");
                if path == "/api/v1/health" {
                    anyhow::ensure!(call.json == json!({"status":"ok"}), "invalid health response");
                }
            }
        }
        Ok(())
    }
}

async fn sweep_one(stack: &Stack, caller: &Caller, method: &str, template: &str, kind: Kind) -> anyhow::Result<()> {
    let normalized = normalize(template);
    let id = if normalized.starts_with("/api/v1/runs/*") || normalized.starts_with("/api/v1/sessions/*") {
        "00000000000000000000000000".to_owned()
    } else {
        Uuid::new_v4().to_string()
    };
    let path = fill(template, &id);
    let body = match (method, normalized.as_str()) {
        ("POST", "/api/v1/environments" | "/api/v1/automations") => flows::created_body(method, &normalized),
        _ => write_body(method, template).or_else(|| flows::empty_json(method, template).then(|| json!({}))),
    };
    let want = expected(method, &normalized, &id)?;
    let signed = stack.stream_response(caller, method, &path, body.as_ref());
    let anonymous = async {
        if matches!(kind, Kind::Read | Kind::Write | Kind::Stream | Kind::Upstream501(_)) {
            let (status, _) = stack.probe_headers(&Caller::Anonymous, method, &path, body.as_ref()).await?;
            anyhow::ensure!(matches!(status, 401 | 403), "anonymous response {status}");
        }
        Ok::<_, anyhow::Error>(())
    };
    let (response, denied) = tokio::join!(signed, anonymous);
    denied?;
    let response = response?;
    want.check_headers(&response)?;
    if path == "/api/v1/attach" {
        let run = stack.post(caller, "/api/v1/runs", &bodies::body("POST", "/api/v1/runs")
            .ok_or_else(|| anyhow::anyhow!("missing run fixture"))?).await?;
        anyhow::ensure!(run.status == 201 && run.json["id"].is_string(), "attach fixture failed");
    }
    let call = if kind == Kind::Stream {
        stack.bounded_response(method, &path, response, matches!(want, Expected::Event)).await?
    } else {
        stack.complete_response(method, &path, response).await?
    };
    want.check_body(&call, &path)?;
    if !matches!(want, Expected::Error(..)) {
        call.confirm();
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn every_operation_answers_signed_in_and_signed_out() -> anyhow::Result<()> {
    let _ = DB_GATE;
    let stack = Stack::start().await?;
    let project = stack.project("sweep").await?;
    let signed_in = Caller::project(project);
    journeys::register_provider(&stack).await?;
    journeys::publish_agent(&stack, &signed_in, "sweep", json!({})).await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_background_tasks
        (id, org_id, project_id, tool_call_id, tool_name, agent_id, run_id, thread_id,
         resource_id, status, args, suspend_payload, retry_count, max_retries,
         timeout_ms, "createdAt", "createdAtZ", "suspendedAt", "suspendedAtZ")
        VALUES ($1, 'local', $2, 'sweep-call', 'sweep-tool', 'sweep', 'sweep-run',
        'sweep-thread', 'sweep-resource', 'suspended', '{}', '{"prompt":"continue"}',
        0, 2, 5000, now(), now(), now(), now())"#,
    )
    .bind(format!("schedules:6c6f63616c:{}:sweep-task", project.simple()))
    .bind(project)
    .execute(stack.pool())
    .await?;
    let mut failures = Vec::new();
    let environment = ("POST", "/api/v1/environments", Kind::Write);
    let ordered = std::iter::once(&environment).chain(cases::CASES.iter().filter(|case| **case != environment));
    for &(method, template, kind) in ordered {
        let attempt = sweep_one(&stack, &signed_in, method, template, kind);
        match tokio::time::timeout(STREAM_WINDOW, attempt).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => failures.push(format!("{method} {template}: {error}")),
            Err(_) => failures.push(format!("{method} {template}: timed out")),
        }
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
