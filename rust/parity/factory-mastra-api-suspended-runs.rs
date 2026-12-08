//! `GET /api/agents/:agentId/suspended-runs`: the suspended agentic-loop runs of an agent, filtered
//! by thread, resource and created date, paged, and reported with their pending tool calls.
//!
//! The original checks the query schema first, then the agent, then a named thread's existence and
//! resource ownership, and only then lists the runs.

use axum::Extension;
use axum::extract::{Path, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use mastra_pg::thread_session_store::{
    CreatedRange, SuspendedRun, load_thread, page_of, suspended_runs_for_thread,
};
use mastra_sessions::suspended_runs::{SuspendedToolCall, suspended_tool_calls};
use serde_json::{Map, Value, json};

use super::factory_mastra_api_agents::{
    normalized_query, optional_string_schema_issue, registry, route_gate_failure,
};
use super::{ProjectReads, native_json};

/// `Number.MAX_SAFE_INTEGER`: zod's integer checks bound every number by it.
const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

#[derive(Clone, Copy)]
enum Lower {
    /// `.positive()`.
    Positive,
    /// `.nonnegative()`.
    NonNegative,
}

struct ListQuery {
    thread_id: Option<String>,
    resource_id: Option<String>,
    per_page: Option<usize>,
    page: Option<usize>,
    from: Option<NaiveDateTime>,
    to: Option<NaiveDateTime>,
}

pub(super) async fn handle(
    Path(agent_id): Path<String>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let query = match parse_query(&normalized_query(&request)) {
        Ok(query) => query,
        Err(issues) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid query parameters", "issues": issues}),
                request.headers(),
            );
        }
    };
    let known_agent = registry()
        .get("agents")
        .and_then(|agents| agents.get(agent_id.as_str()))
        .is_some();
    if !known_agent {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!("Agent with id {agent_id} not found")}),
            request.headers(),
        );
    }
    if let Some(thread_id) = query.thread_id.as_deref() {
        let thread = match load_thread(&storage.pool, thread_id).await {
            Ok(thread) => thread,
            Err(error) => {
                return storage_failure("Suspended-runs thread lookup failed", error, request.headers());
            }
        };
        let Some(thread) = thread else {
            return forbidden("Access denied: thread not found", request.headers());
        };
        let owner = thread.resource_id.as_deref().filter(|id| !id.is_empty());
        if let (Some(owner), Some(requested)) = (owner, query.resource_id.as_deref()) {
            if owner != requested {
                return forbidden(
                    "Access denied: thread belongs to a different resource",
                    request.headers(),
                );
            }
        }
    }
    let from = query.from.map(naive_text);
    let to = query.to.map(naive_text);
    let created = CreatedRange {
        from: from.as_deref(),
        to: to.as_deref(),
    };
    let runs = match suspended_runs_for_thread(
        &storage.pool,
        &agent_id,
        None,
        query.thread_id.as_deref(),
        query.resource_id.as_deref(),
        created,
    )
    .await
    {
        Ok(runs) => runs,
        Err(error) => {
            return storage_failure("Suspended-runs listing failed", error, request.headers());
        }
    };
    let (runs, total) = page_of(runs, query.per_page, query.page);
    let runs: Vec<Value> = runs.into_iter().map(run_json).collect();
    native_json(
        StatusCode::OK,
        json!({"runs": runs, "total": total}),
        request.headers(),
    )
}

fn parse_query(query: &Map<String, Value>) -> Result<ListQuery, Vec<Value>> {
    let mut issues = Vec::new();
    issues.extend(optional_string_schema_issue(
        "threadId",
        query.get("threadId"),
    ));
    issues.extend(optional_string_schema_issue(
        "resourceId",
        query.get("resourceId"),
    ));
    let per_page = number_field("perPage", query.get("perPage"), Lower::Positive, &mut issues);
    let page = number_field("page", query.get("page"), Lower::NonNegative, &mut issues);
    let from = date_field("fromDate", query.get("fromDate"), &mut issues);
    let to = date_field("toDate", query.get("toDate"), &mut issues);
    // The date-order refinement runs only once every field has passed its own schema.
    if issues.is_empty() {
        if let (Some(from), Some(to)) = (from, to) {
            if from > to {
                push_issue(
                    &mut issues,
                    "fromDate",
                    "fromDate must be less than or equal to toDate",
                );
            }
        }
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    Ok(ListQuery {
        thread_id: string_value(query, "threadId"),
        resource_id: string_value(query, "resourceId"),
        per_page,
        page,
        from,
        to,
    })
}

fn string_value(query: &Map<String, Value>, key: &str) -> Option<String> {
    query
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// `z.coerce.number().int()` plus a lower bound. A repeated key arrives as an array, which
/// `Number()` reads as NaN.
fn number_field(
    field: &'static str,
    value: Option<&Value>,
    lower: Lower,
    issues: &mut Vec<Value>,
) -> Option<usize> {
    let number = match value {
        None => return None,
        Some(Value::String(text)) => js_number(text),
        Some(_) => f64::NAN,
    };
    if number.is_nan() {
        push_issue(issues, field, "Invalid input: expected number, received NaN");
        return None;
    }
    if number.is_infinite() {
        push_issue(
            issues,
            field,
            if number.is_sign_negative() {
                "Invalid input: expected number, received -Infinity"
            } else {
                "Invalid input: expected number, received Infinity"
            },
        );
        return None;
    }
    if number.fract() != 0.0 {
        push_issue(issues, field, "Invalid input: expected int, received number");
        return None;
    }
    if number > MAX_SAFE {
        push_issue(
            issues,
            field,
            "Too big: expected int to be <=9007199254740991",
        );
        return None;
    }
    let too_small = match lower {
        Lower::Positive => number <= 0.0,
        Lower::NonNegative => number < 0.0,
    };
    if too_small {
        let bound = match lower {
            Lower::Positive => ">0",
            Lower::NonNegative => ">=0",
        };
        push_issue(
            issues,
            field,
            &format!("Too small: expected number to be {bound}"),
        );
        return None;
    }
    Some(number as usize)
}

/// `z.coerce.date()`: an absent field stays absent; anything `new Date()` cannot read is an issue.
fn date_field(
    field: &'static str,
    value: Option<&Value>,
    issues: &mut Vec<Value>,
) -> Option<NaiveDateTime> {
    let parsed = match value {
        None => return None,
        Some(Value::String(text)) => parse_date(text),
        Some(_) => None,
    };
    if parsed.is_none() {
        push_issue(issues, field, "Invalid input: expected date, received Date");
    }
    parsed
}

/// A date-time or a date-only string, as UTC. Date-only text is UTC midnight, as `new Date()` reads it.
fn parse_date(text: &str) -> Option<NaiveDateTime> {
    if let Ok(date) = DateTime::parse_from_rfc3339(text) {
        return Some(date.with_timezone(&Utc).naive_utc());
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()?
        .and_hms_opt(0, 0, 0)
}

/// The UTC naive text the store's created-date bounds take.
fn naive_text(date: NaiveDateTime) -> String {
    date.format("%Y-%m-%dT%H:%M:%S%.3f").to_string()
}

/// `Number(text)` for the query strings this route reads: trimmed, empty is 0, `Infinity` signed,
/// otherwise a decimal literal. Anything else is NaN.
fn js_number(text: &str) -> f64 {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0.0;
    }
    match trimmed {
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ if trimmed
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'+' | b'-' | b'e' | b'E')) =>
        {
            trimmed.parse().unwrap_or(f64::NAN)
        }
        _ => f64::NAN,
    }
}

fn push_issue(issues: &mut Vec<Value>, field: &str, message: &str) {
    issues.push(json!({"field": field, "message": message}));
}

/// One suspended run in the original's listing shape: `threadId` and `resourceId` appear only
/// when the run carries them.
fn run_json(run: SuspendedRun) -> Value {
    let mut object = Map::new();
    object.insert("runId".to_owned(), json!(run.run_id));
    object.insert("status".to_owned(), json!("suspended"));
    if let Some(thread_id) = run.thread_id {
        object.insert("threadId".to_owned(), json!(thread_id));
    }
    if let Some(resource_id) = run.resource_id {
        object.insert("resourceId".to_owned(), json!(resource_id));
    }
    object.insert("suspendedAt".to_owned(), json!(run.updated_at));
    let tool_calls: Vec<Value> = suspended_tool_calls(&run.snapshot)
        .into_iter()
        .map(tool_call_json)
        .collect();
    object.insert("toolCalls".to_owned(), Value::Array(tool_calls));
    Value::Object(object)
}

fn tool_call_json(call: SuspendedToolCall) -> Value {
    let mut object = Map::new();
    if let Some(id) = call.tool_call_id {
        object.insert("toolCallId".to_owned(), json!(id));
    }
    if let Some(name) = call.tool_name {
        object.insert("toolName".to_owned(), json!(name));
    }
    object.insert("requiresApproval".to_owned(), json!(call.requires_approval));
    if let Some(args) = call.args {
        object.insert("args".to_owned(), args);
    }
    if let Some(payload) = call.suspend_payload {
        object.insert("suspendPayload".to_owned(), payload);
    }
    Value::Object(object)
}

fn forbidden(message: &str, headers: &HeaderMap) -> Response {
    native_json(StatusCode::FORBIDDEN, json!({"error": message}), headers)
}

fn storage_failure(context: &str, error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("{context}: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "Internal server error."}),
        headers,
    )
}
