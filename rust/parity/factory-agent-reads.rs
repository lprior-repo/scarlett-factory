use axum::{
    Extension,
    extract::{Path, Request},
    http::StatusCode,
    response::Response,
};
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{ProjectReads, factory_mastra_api_agents, native_json};

/// GET /api/agents/:agentId/threads/:threadId/objective
pub(super) async fn objective(
    Extension(storage): Extension<ProjectReads>,
    Path((agent_id, thread_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    let headers = request.headers();
    if let Some(response) = factory_mastra_api_agents::route_gate_failure(&request) {
        return response;
    }
    if !factory_mastra_api_agents::agent_is_registered(&agent_id) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Agent not found"}),
            headers,
        );
    }
    let resource_id = query_value(&request, "resourceId");
    let row = sqlx::query_as::<_, (String, Option<Value>)>(
        r#"SELECT t."resourceId", s.value
           FROM mastra_threads t LEFT JOIN mastra_thread_state s
             ON s."threadId" = t.id AND s.type = 'goal'
           WHERE t.id = $1"#,
    )
    .bind(&thread_id)
    .fetch_optional(&storage.pool)
    .await;
    match row {
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Thread not found"}),
            headers,
        ),
        Ok(Some((owner, _))) if resource_id.is_some_and(|id| id != owner) => native_json(
            StatusCode::FORBIDDEN,
            json!({"error":"Access denied: thread resource mismatch"}),
            headers,
        ),
        Ok(Some((_, goal))) => native_json(StatusCode::OK, goal_response(goal), headers),
        Err(error) => storage_error(error, headers),
    }
}

fn goal_response(goal: Option<Value>) -> Value {
    let Some(Value::Object(mut fields)) = goal else {
        return json!({});
    };
    // The native registry has no per-agent override for the run budget.
    if fields.get("maxRuns").is_none_or(Value::is_null) {
        fields.insert(
            "maxRuns".into(),
            json!(mastra_contracts::goal::DEFAULT_GOAL_MAX_RUNS),
        );
    }
    json!({"goal":fields})
}

/// GET /api/agents/:agentId/suspended-runs
/// Lists only persisted suspended runs whose snapshots identify this agent.
pub(super) async fn suspended_runs(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = factory_mastra_api_agents::route_gate_failure(&request) {
        return response;
    }
    if !factory_mastra_api_agents::agent_is_registered(&agent_id) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Agent not found"}),
            request.headers(),
        );
    }
    let query: std::collections::HashMap<String, String> = request
        .uri()
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .into_owned()
                .collect()
        })
        .unwrap_or_default();
    match query.get("perPage").map(|v| v.parse::<i64>()).transpose() {
        Ok(Some(n)) if n <= 0 => {
            return query_error("perPage", "Too small: expected number to be >0", &request);
        }
        Ok(_) => (),
        Err(_) => {
            return query_error(
                "perPage",
                "Invalid input: expected number, received NaN",
                &request,
            );
        }
    };
    match query.get("page").map(|v| v.parse::<i64>()).transpose() {
        Ok(Some(n)) if n < 0 => {
            return query_error("page", "Too small: expected number to be >=0", &request);
        }
        Ok(_) => (),
        Err(_) => {
            return query_error(
                "page",
                "Invalid input: expected number, received NaN",
                &request,
            );
        }
    };
    let from_date = match query
        .get("fromDate")
        .map(|v| DateTime::parse_from_rfc3339(v).map(|d| d.with_timezone(&Utc)))
        .transpose()
    {
        Ok(d) => d,
        Err(_) => return query_error("fromDate", "Invalid date", &request),
    };
    let to_date = match query
        .get("toDate")
        .map(|v| DateTime::parse_from_rfc3339(v).map(|d| d.with_timezone(&Utc)))
        .transpose()
    {
        Ok(d) => d,
        Err(_) => return query_error("toDate", "Invalid date", &request),
    };
    if matches!((from_date,to_date),(Some(a),Some(b)) if a > b) {
        return query_error(
            "fromDate",
            "fromDate must be less than or equal to toDate",
            &request,
        );
    }
    let thread_id = query.get("threadId").map(String::as_str);
    let resource_id = query.get("resourceId").map(String::as_str);
    if let Some(thread_id) = thread_id {
        match sqlx::query_scalar::<_, String>(
            "SELECT \"resourceId\" FROM mastra_threads WHERE id=$1",
        )
        .bind(thread_id)
        .fetch_optional(&storage.pool)
        .await
        {
            Ok(None) => {
                return native_json(
                    StatusCode::FORBIDDEN,
                    json!({"error":"Access denied: thread not found"}),
                    request.headers(),
                );
            }
            Err(error) => return storage_error(error, request.headers()),
            Ok(Some(owner_resource))
                if resource_id.is_some_and(|requested| requested != owner_resource) =>
            {
                return native_json(
                    StatusCode::FORBIDDEN,
                    json!({"error":"Access denied: thread resource mismatch"}),
                    request.headers(),
                );
            }
            Ok(Some(_)) => (),
        }
    }
    let result = read_suspended(
        &storage.pool,
        &agent_id,
        thread_id,
        resource_id,
        from_date,
        to_date,
        query.get("perPage").and_then(|v| v.parse::<usize>().ok()),
        query.get("page").and_then(|v| v.parse::<usize>().ok()),
    )
    .await;
    match result {
        Ok(body) => native_json(StatusCode::OK, body, request.headers()),
        Err(error) => storage_error(error, request.headers()),
    }
}

async fn read_suspended(
    pool: &PgPool,
    agent_id: &str,
    thread_id: Option<&str>,
    resource_id: Option<&str>,
    from_date: Option<DateTime<Utc>>,
    to_date: Option<DateTime<Utc>>,
    per_page: Option<usize>,
    page: Option<usize>,
) -> Result<Value, sqlx::Error> {
    // This mirrors Mastra's two standard agent-loop workflow names and its
    // newest-first ordering. Snapshots are filtered by embedded agent id after retrieval.
    let names = ["agentic-loop", "durable-agentic-loop"];
    let mut rows = sqlx::query_as::<_, (String, Value, Option<String>, DateTime<Utc>)>(
        r#"SELECT run_id, snapshot, "resourceId", COALESCE("updatedAtZ", "updatedAt" AT TIME ZONE 'UTC')
           FROM mastra_workflow_snapshot
           WHERE workflow_name = ANY($1) AND snapshot->>'status' = 'suspended'
             AND ($2::timestamptz IS NULL OR COALESCE("createdAtZ", "createdAt" AT TIME ZONE 'UTC') >= $2)
             AND ($3::timestamptz IS NULL OR COALESCE("createdAtZ", "createdAt" AT TIME ZONE 'UTC') <= $3)
             AND ($4::text IS NULL OR "resourceId" = $4)
           ORDER BY array_position($1, workflow_name), COALESCE("createdAtZ", "createdAt" AT TIME ZONE 'UTC') DESC, run_id"#,
    )
    .bind(&names[..]).bind(from_date).bind(to_date).bind(resource_id).fetch(pool);
    let range = per_page.zip(page).map(|(size, page)| {
        let start = page.saturating_mul(size);
        start..start.saturating_add(size)
    });
    let mut matches = Vec::new();
    let mut total = 0;
    while let Some((run_id, snapshot, row_resource, updated)) = rows.try_next().await? {
        if snapshot_agent_id(&snapshot) != Some(agent_id) {
            continue;
        }
        let memory = snapshot_memory_info(&snapshot);
        let run_thread = memory
            .and_then(|m| m.get("threadId"))
            .and_then(Value::as_str);
        let run_resource = row_resource.as_deref().or_else(|| {
            memory
                .and_then(|m| m.get("resourceId"))
                .and_then(Value::as_str)
        });
        if thread_id.is_some_and(|id| run_thread != Some(id))
            || resource_id.is_some_and(|id| run_resource != Some(id))
        {
            continue;
        }
        let index = total;
        total += 1;
        if range.as_ref().is_some_and(|page| !page.contains(&index)) {
            continue;
        }
        let mut run = json!({
            "runId":run_id, "status":"suspended",
            "suspendedAt":updated.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "toolCalls":suspended_tool_calls(&snapshot)
        });
        if let Some(id) = run_thread {
            run["threadId"] = json!(id);
        }
        if let Some(id) = run_resource {
            run["resourceId"] = json!(id);
        }
        matches.push(run);
    }
    Ok(json!({"runs":matches,"total":total}))
}

fn snapshot_agent_id(snapshot: &Value) -> Option<&str> {
    let context = snapshot.get("context")?.as_object()?;
    for step in context.values() {
        if step.get("status").and_then(Value::as_str) == Some("suspended") {
            if let Some(id) = step
                .pointer("/suspendPayload/__agentId")
                .and_then(Value::as_str)
            {
                return Some(id);
            }
        }
    }
    context
        .get("input")
        .and_then(|v| v.get("agentId"))
        .and_then(Value::as_str)
}
fn snapshot_memory_info(snapshot: &Value) -> Option<&Value> {
    let context = snapshot.get("context")?.as_object()?;
    for step in context.values() {
        if step.get("status").and_then(Value::as_str) == Some("suspended") {
            if let Some(info) = step.pointer("/suspendPayload/__streamState/messageList/memoryInfo")
            {
                return Some(info);
            }
        }
    }
    context
        .get("input")
        .and_then(|v| v.get("messageListState"))
        .and_then(|v| v.get("memoryInfo"))
}
fn suspended_tool_calls(snapshot: &Value) -> Vec<Value> {
    let Some(context) = snapshot.get("context").and_then(Value::as_object) else {
        return vec![];
    };
    let mut calls = Vec::new();
    for (key, step) in context {
        if step["status"] != "suspended" {
            continue;
        }
        let payload = &step["suspendPayload"];
        let iterations = payload.pointer("/__workflow_meta/foreachOutput");
        let entries: Vec<_> = match iterations {
            Some(Value::Array(values)) => values.iter().collect(),
            Some(Value::Object(values)) => values.values().collect(),
            _ => Vec::new(),
        };
        let mut payloads: Vec<_> = entries
            .into_iter()
            .filter(|step| step["status"] == "suspended")
            .filter_map(|step| step.get("suspendPayload"))
            .collect();
        if payloads.is_empty() {
            payloads.push(payload);
        }
        for payload in payloads {
            if let Some(call) = suspended_call(snapshot, key, payload) {
                calls.push(call);
            }
        }
    }
    calls
}

fn suspended_call(snapshot: &Value, key: &str, payload: &Value) -> Option<Value> {
    let approval = payload
        .get("requireToolApproval")
        .filter(|a| a.is_object())
        .or_else(|| {
            (payload["type"] == "approval" && payload["toolCallId"].is_string()).then_some(payload)
        });
    if let Some(approval) = approval {
        return Some(
            json!({"toolCallId":approval["toolCallId"], "toolName":approval["toolName"],
            "args":approval["args"], "requiresApproval":true}),
        );
    }
    if ["toolCallSuspended", "toolName", "toolCallId"]
        .iter()
        .all(|field| payload[*field].is_null())
    {
        return None;
    }
    let mut call = json!({"requiresApproval":false});
    for (source, dest) in [
        ("toolCallId", "toolCallId"),
        ("toolName", "toolName"),
        ("toolCallSuspended", "suspendPayload"),
    ] {
        if let Some(value) = payload.get(source) {
            call[dest] = value.clone();
        }
    }
    if call["toolCallId"].is_null()
        && let Some(labels) = snapshot["resumeLabels"].as_object()
    {
        let mut labels = labels.iter().filter(|(_, target)| target["stepId"] == key);
        if let (Some((label, _)), None) = (labels.next(), labels.next()) {
            call["toolCallId"] = json!(label);
        }
    }
    Some(call)
}

fn query_error(field: &str, message: &str, request: &Request) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid query parameters","issues":[{"field":field,"message":message}]}),
        request.headers(),
    )
}

fn query_value(request: &Request, key: &str) -> Option<String> {
    request.uri().query().and_then(|query| {
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
    })
}

fn storage_error(error: impl std::fmt::Display, headers: &axum::http::HeaderMap) -> Response {
    tracing::error!(%error, "agent objective read failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error reading thread goal"}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request as HttpRequest;

    #[test]
    fn missing_goal_and_effective_budget() {
        assert_eq!(goal_response(None), json!({}));
        assert_eq!(goal_response(Some(json!({})))["goal"]["maxRuns"], 50);
        assert_eq!(
            goal_response(Some(json!({"maxRuns":8})))["goal"]["maxRuns"],
            8
        );
    }

    #[test]
    fn parses_resource_query() {
        let request = HttpRequest::builder()
            .uri("/api/agents/code-agent/threads/t?resourceId=local")
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(
            query_value(&request, "resourceId").as_deref(),
            Some("local")
        );
    }

    #[test]
    fn agent_lookup_uses_registered_registry() {
        assert!(factory_mastra_api_agents::agent_is_registered("code-agent"));
        assert!(!factory_mastra_api_agents::agent_is_registered(
            "missing-route-check-agent"
        ));
    }

    #[test]
    fn snapshot_helpers_select_agent_memory_and_suspended_tool() {
        let snapshot = json!({
            "status":"suspended",
            "context":{
                "step-a":{"status":"suspended","suspendPayload":{
                    "__agentId":"code-agent",
                    "toolCallId":"call-1",
                    "toolName":"ask_user",
                    "toolCallSuspended":{"question":"synthetic"},
                    "__streamState":{"messageList":{"memoryInfo":{"threadId":"thread-a","resourceId":"local"}}}
                }},
                "input":{"agentId":"ignored"}
            }
        });
        assert_eq!(snapshot_agent_id(&snapshot), Some("code-agent"));
        assert_eq!(
            snapshot_memory_info(&snapshot)
                .and_then(|v| v.get("threadId"))
                .and_then(Value::as_str),
            Some("thread-a")
        );
        let calls = suspended_tool_calls(&snapshot);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["toolCallId"], "call-1");
        assert_eq!(calls[0]["requiresApproval"], false);
        assert_eq!(calls[0]["suspendPayload"]["question"], "synthetic");
    }
}
