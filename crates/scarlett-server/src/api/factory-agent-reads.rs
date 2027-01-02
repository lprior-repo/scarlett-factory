use axum::{
    Extension,
    extract::{Path, Request},
    http::StatusCode,
    response::Response,
};
use chrono::{DateTime, Utc};
use scarlett_runtime::pg::workflow_step_reads::{
    SuspendedResource, SuspendedWorkflowFilter, SuspendedWorkflowReadError,
    load_suspended_workflow_metadata,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{ProjectReads, factory_scarlett_api_agents, native_json};
use scarlett_runtime::pg::memory_api::MemoryScope;

fn request_scope(
    request: &Request,
    headers: &axum::http::HeaderMap,
) -> Result<MemoryScope, Response> {
    request
        .extensions()
        .get::<super::parity::ProjectScope>()
        .cloned()
        .map(|scope| MemoryScope::new(scope.org_id(), scope.project_id()))
        .ok_or_else(|| {
            native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            )
        })
}

/// GET /api/agents/:agentId/threads/:threadId/objective
pub(super) async fn objective(
    Extension(storage): Extension<ProjectReads>,
    Path((agent_id, thread_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    let headers = request.headers();
    if let Some(response) = factory_scarlett_api_agents::route_gate_failure(&request) {
        return response;
    }
    if !factory_scarlett_api_agents::agent_is_registered(&agent_id) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Agent not found"}),
            headers,
        );
    }
    let scope = match request_scope(&request, headers) {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let resource_id = query_value(&request, "resourceId");
    let row = sqlx::query_as::<_, (String, Option<Value>)>(
        r#"SELECT t."resourceId", s.value
           FROM scarlett_threads t LEFT JOIN scarlett_thread_state s
             ON s."threadId" = t.id AND s.type = 'goal'
           WHERE t.id = $1 AND t.org_id = $2 AND t.project_id = $3"#,
    )
    .bind(&thread_id)
    .bind(scope.org_id())
    .bind(scope.project_id())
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
            json!({"error":"Access denied: thread belongs to a different resource"}),
            headers,
        ),
        Ok(Some((_, goal))) => native_json(StatusCode::OK, goal_response(goal), headers),
        Err(error) => storage_error(error, headers),
    }
}

pub(super) fn goal_response(goal: Option<Value>) -> Value {
    let Some(Value::Object(mut fields)) = goal else {
        return json!({});
    };
    fields.retain(|field, _| {
        matches!(
            field.as_str(),
            "id" | "objective"
                | "status"
                | "runsUsed"
                | "maxRuns"
                | "judgeModelId"
                | "startedAt"
                | "updatedAt"
                | "pausedReason"
        )
    });
    // The native registry has no per-agent override for the run budget.
    if fields.get("maxRuns").is_none_or(Value::is_null) {
        fields.insert(
            "maxRuns".into(),
            json!(scarlett_core::contracts::goal::DEFAULT_GOAL_MAX_RUNS),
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
    if let Some(response) = factory_scarlett_api_agents::route_gate_failure(&request) {
        return response;
    }
    let Ok(auth) = super::factory_request_auth::resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    };
    if !factory_scarlett_api_agents::agent_is_registered(&agent_id) {
        match super::factory_scarlett_api_stored_agents::get_resolved_in(
            &storage.pool,
            super::parity::mastra::stored_scope::StoredScope::of(request.extensions()),
            &agent_id,
            "published",
        )
        .await
        {
            Ok(Some(config))
                if config["status"] == "published"
                    && super::factory_scarlett_api_agent_generate::visible(
                        config["authorId"].as_str(),
                        config["visibility"].as_str(),
                        &auth.user_id,
                    ) => {}
            Err(error) => return storage_error(error, request.headers()),
            _ => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":"Agent not found"}),
                    request.headers(),
                );
            }
        }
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
    let scope = match request_scope(&request, request.headers()) {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    if let Some(thread_id) = thread_id {
        match sqlx::query_scalar::<_, String>(
            "SELECT \"resourceId\" FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3",
        )
        .bind(thread_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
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
                    json!({"error":"Access denied: thread belongs to a different resource"}),
                    request.headers(),
                );
            }
            Ok(Some(_)) => (),
        }
    }
    let result = read_suspended(
        &storage.pool,
        &auth.user_id,
        &scope,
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
        Err(SuspendedWorkflowReadError::Budget) => native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"Suspended workflow run list exceeds the read budget"}),
            request.headers(),
        ),
        Err(error) => storage_error(error, request.headers()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn read_suspended(
    pool: &PgPool,
    owner: &str,
    tenant: &MemoryScope,
    agent_id: &str,
    thread_id: Option<&str>,
    resource_id: Option<&str>,
    from_date: Option<DateTime<Utc>>,
    to_date: Option<DateTime<Utc>>,
    per_page: Option<usize>,
    page: Option<usize>,
) -> Result<Value, SuspendedWorkflowReadError> {
    let names = scarlett_runtime::pg::thread_session_store::suspended_workflow_names(None);
    let rows = load_suspended_workflow_metadata(
        pool,
        SuspendedWorkflowFilter {
            workflow_names: &names,
            thread_id,
            from_us: from_date.map(|date| date.timestamp_micros()),
            to_us: to_date.map(|date| date.timestamp_micros()),
            resource: resource_id.map_or(SuspendedResource::Any, SuspendedResource::Exact),
            org_id: Some(tenant.org_id()),
            project_id: Some(tenant.project_id()),
            ..Default::default()
        },
    )
    .await?;
    let range = per_page.zip(page).map(|(size, page)| {
        let start = page.saturating_mul(size);
        start..start.saturating_add(size)
    });
    let mut matches = Vec::new();
    let mut total = 0;
    let approvals=sqlx::query_as::<_,(String,Option<String>,Option<String>,DateTime<Utc>,Option<Value>)>(r#"WITH candidates AS MATERIALIZED (
      SELECT run_id,"resourceId",COALESCE(snapshot#>>'{input,memory,thread,id}',snapshot#>>'{input,memory,thread}') AS thread,
        COALESCE("updatedAtZ","updatedAt" AT TIME ZONE 'UTC') AS updated,
        CASE WHEN snapshot->>'status'='resuming' THEN jsonb_build_array(snapshot->'rollbackCall') ELSE
          jsonb_path_query_array(snapshot,'$.calls[*] ? (@.requiresApproval == true && !exists(@.approved))') END AS calls
      FROM public.scarlett_workflow_snapshot
      WHERE workflow_name=$1 AND (snapshot->>'status'='suspended' OR (snapshot->>'status'='resuming'
          AND snapshot ? 'rollbackCall' AND NOT snapshot ? 'executionStarted'
          AND (snapshot->>'claimExpiresAt')::bigint <= floor(extract(epoch FROM clock_timestamp())*1000)::bigint))
        AND snapshot->>'owner'=$2 AND snapshot->>'agentId'=$3
        AND snapshot->>'orgId'=$8 AND snapshot->>'projectId'=$9
        AND ($4::text IS NULL OR "resourceId"=$4)
        AND ($5::text IS NULL OR COALESCE(snapshot#>>'{input,memory,thread,id}',snapshot#>>'{input,memory,thread}')=$5)
        AND ($6::timestamptz IS NULL OR "createdAt" AT TIME ZONE 'UTC'>=$6)
        AND ($7::timestamptz IS NULL OR "createdAt" AT TIME ZONE 'UTC'<=$7)
      ORDER BY "createdAt" DESC,run_id LIMIT 501)
      SELECT run_id,"resourceId",thread,updated,CASE WHEN sum(octet_length(calls::text)) OVER()<=8388608 THEN calls END
      FROM candidates ORDER BY updated DESC,run_id"#)
      .bind(super::factory_scarlett_api_agent_generate::approval::WORKFLOW).bind(owner).bind(agent_id).bind(resource_id).bind(thread_id).bind(from_date).bind(to_date).bind(tenant.org_id()).bind(tenant.project_id().to_string()).fetch_all(pool).await?;
    if approvals.len() + rows.len() > 500 {
        return Err(SuspendedWorkflowReadError::Budget);
    }
    for (run_id, resource, thread, updated, calls) in approvals {
        let calls = calls.ok_or(SuspendedWorkflowReadError::Budget)?;
        let index = total;
        total += 1;
        if range.as_ref().is_some_and(|page| !page.contains(&index)) {
            continue;
        }
        matches.push(suspended_run(
            run_id,
            updated,
            calls,
            [
                ("resourceId", resource.as_deref()),
                ("threadId", thread.as_deref()),
            ],
        ));
    }
    for row in rows {
        let snapshot = row.snapshot;
        if snapshot_agent_id(&snapshot) != Some(agent_id) {
            continue;
        }
        let memory = snapshot_memory_info(&snapshot);
        let run_thread = memory
            .and_then(|m| m.get("threadId"))
            .and_then(Value::as_str);
        let run_resource = row.resource_id.as_deref().or_else(|| {
            memory
                .and_then(|m| m.get("resourceId"))
                .and_then(Value::as_str)
        });
        let canonical_thread_id = row.thread_id.as_str();
        if canonical_thread_id.is_empty() {
            continue;
        }
        if thread_id
            .filter(|id| !id.is_empty())
            .is_some_and(|id| canonical_thread_id != id)
            || run_thread.is_some_and(|snapshot_thread| snapshot_thread != canonical_thread_id)
            || resource_id.is_some_and(|id| run_resource != Some(id))
        {
            continue;
        }
        let index = total;
        total += 1;
        if range.as_ref().is_some_and(|page| !page.contains(&index)) {
            continue;
        }
        let updated = row
            .updated_at_ms
            .and_then(DateTime::from_timestamp_millis)
            .ok_or(SuspendedWorkflowReadError::Timestamp)?;
        matches.push(suspended_run(
            row.run_id,
            updated,
            json!(suspended_tool_calls(&snapshot)),
            [
                ("threadId", Some(canonical_thread_id)),
                ("resourceId", run_resource),
            ],
        ));
    }
    Ok(json!({"runs":matches,"total":total}))
}

fn suspended_run<'a>(
    run_id: String,
    updated: DateTime<Utc>,
    calls: Value,
    metadata: impl IntoIterator<Item = (&'static str, Option<&'a str>)>,
) -> Value {
    let mut run = json!({
        "runId":run_id,
        "status":"suspended",
        "suspendedAt":updated.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "toolCalls":calls
    });
    for (field, value) in metadata {
        if let Some(value) = value {
            run[field] = json!(value);
        }
    }
    run
}

fn suspended_steps(snapshot: &Value) -> impl Iterator<Item = (&str, &Value)> + '_ {
    snapshot
        .get("context")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|context| context.iter())
        .map(|(key, step)| (key.as_str(), step))
        .filter(|(_, step)| step.get("status").and_then(Value::as_str) == Some("suspended"))
}

fn snapshot_agent_id(snapshot: &Value) -> Option<&str> {
    suspended_steps(snapshot)
        .find_map(|(_, step)| {
            step.pointer("/suspendPayload/__agentId")
                .and_then(Value::as_str)
        })
        .or_else(|| {
            snapshot
                .get("context")?
                .get("input")?
                .get("agentId")?
                .as_str()
        })
}

fn snapshot_memory_info(snapshot: &Value) -> Option<&Value> {
    suspended_steps(snapshot)
        .find_map(|(_, step)| step.pointer("/suspendPayload/__streamState/messageList/memoryInfo"))
        .or_else(|| {
            snapshot
                .get("context")?
                .get("input")?
                .get("messageListState")?
                .get("memoryInfo")
        })
}

fn suspended_tool_calls(snapshot: &Value) -> Vec<Value> {
    let mut calls = Vec::new();
    for (key, step) in suspended_steps(snapshot) {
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

pub(super) fn query_value(request: &Request, key: &str) -> Option<String> {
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
    use axum::Router;
    use axum::body::{Body, to_bytes};
    use axum::http::Request as HttpRequest;
    use axum::http::{Method, header};
    use replay_db_rs::{ReplayDb, ToolPaths};
    use std::error::Error;
    use tower::ServiceExt;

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
        assert!(factory_scarlett_api_agents::agent_is_registered(
            "code-agent"
        ));
        assert!(!factory_scarlett_api_agents::agent_is_registered(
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

    async fn reads_fixture(db: &ReplayDb) -> Result<(Router, PgPool), Box<dyn Error>> {
        let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
            &db.url(),
        );
        let pool = storage.pool.clone();
        let router = crate::units::test_app(storage);
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        Ok((router, pool))
    }

    async fn get_json(router: &Router, uri: &str) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let request = HttpRequest::builder()
            .method(Method::GET)
            .uri(uri)
            .header("origin", "http://localhost")
            .header(header::HOST, "localhost")
            .body(Body::empty())?;
        let response = router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 65_536).await?;
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    async fn seed_thread(pool: &PgPool, id: &str, resource_id: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO scarlett_threads (id, "resourceId", title, "createdAt", "updatedAt")
VALUES ($1, $2, 'seed thread', now(), now())"#,
        )
        .bind(id)
        .bind(resource_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn seed_goal(pool: &PgPool, thread_id: &str, goal: Value) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO scarlett_thread_state ("threadId", type, value, "createdAt", "updatedAt")
VALUES ($1, 'goal', $2, now(), now())"#,
        )
        .bind(thread_id)
        .bind(sqlx::types::Json(goal))
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn seed_journal_run(
        pool: &PgPool,
        workflow: &str,
        run_id: &str,
        resource_id: &str,
        snapshot: Value,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let thread_id = snapshot_memory_info(&snapshot)
            .and_then(|memory| memory.get("threadId"))
            .and_then(Value::as_str);
        sqlx::query(
            r#"WITH inserted AS (
                INSERT INTO public.scarlett_workflow_runs
                    (workflow_name, run_id, "resourceId", "threadId", status, header, "lastSeq", "startStateSeq",
                     "stateShared", "stateSeq", "statePatchCount", "statePatchBytes", "runToken",
                     "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
                VALUES ($1, $2, $3, $9, $4::jsonb->>'status', $4::jsonb - 'context', 1, 0, false, 0, 0, 0, 'test-token',
                        $5, $6, $7, $8)
                RETURNING workflow_name, run_id
            )
            INSERT INTO public.scarlett_workflow_run_entries
                (workflow_name, run_id, seq, kind, step_id, payload)
            SELECT workflow_name, run_id, step.ord::integer, 'step', step.key, step.value
            FROM inserted CROSS JOIN LATERAL jsonb_each($4->'context') WITH ORDINALITY step(key, value, ord)"#,
        )
        .bind(workflow)
        .bind(run_id)
        .bind(resource_id)
        .bind(sqlx::types::Json(&snapshot))
        .bind(created_at.naive_utc())
        .bind(updated_at.naive_utc())
        .bind(created_at)
        .bind(updated_at)
        .bind(thread_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    fn suspended_snapshot(
        agent_id: &str,
        thread_id: &str,
        resource_id: &str,
        tool_call_id: &str,
        tool_name: &str,
        question: &str,
        nested: bool,
    ) -> Value {
        let memory = json!({"threadId": thread_id, "resourceId": resource_id});
        let call = json!({
            "toolCallId": tool_call_id,
            "toolName": tool_name,
            "toolCallSuspended": {"question": question}
        });
        let step_payload = if nested {
            json!({
                "__agentId": agent_id,
                "__workflow_meta": {"foreachOutput": [
                    {"status": "success", "suspendPayload": {
                        "toolCallId": "call-noise", "toolName": "noise_tool",
                        "toolCallSuspended": {"question": "noise"}
                    }},
                    {"status": "suspended", "suspendPayload": call}
                ]},
                "__streamState": {"messageList": {"memoryInfo": memory}}
            })
        } else {
            json!({
                "__agentId": agent_id,
                "toolCallId": tool_call_id,
                "toolName": tool_name,
                "toolCallSuspended": {"question": question},
                "__streamState": {"messageList": {"memoryInfo": memory}}
            })
        };
        json!({
            "status": "suspended",
            "context": {"step-1": {"status": "suspended", "suspendPayload": step_payload}}
        })
    }

    #[tokio::test]
    async fn objective_returns_exact_goal_effective_budget_and_rejects_foreign_resource()
    -> Result<(), Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let (router, pool) = reads_fixture(&db).await?;

        seed_thread(&pool, "thread-exact", "local").await?;
        seed_goal(
            &pool,
            "thread-exact",
            json!({"objective": "Ship release", "maxRuns": 7}),
        )
        .await?;
        seed_thread(&pool, "thread-default-budget", "local").await?;
        seed_goal(
            &pool,
            "thread-default-budget",
            json!({"objective": "No explicit budget"}),
        )
        .await?;
        seed_thread(&pool, "thread-no-goal", "local").await?;

        let (status, body) = get_json(
            &router,
            "/api/agents/code-agent/threads/thread-exact/objective",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"goal": {"objective": "Ship release", "maxRuns": 7}})
        );

        let (_, body) = get_json(
            &router,
            "/api/agents/code-agent/threads/thread-default-budget/objective",
        )
        .await?;
        assert_eq!(body["goal"]["objective"], json!("No explicit budget"));
        assert_eq!(
            body["goal"]["maxRuns"],
            scarlett_core::contracts::goal::DEFAULT_GOAL_MAX_RUNS
        );

        let (_, body) = get_json(
            &router,
            "/api/agents/code-agent/threads/thread-no-goal/objective",
        )
        .await?;
        assert_eq!(body, json!({}));

        let (status, body) = get_json(
            &router,
            "/api/agents/code-agent/threads/thread-exact/objective?resourceId=other-resource",
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            body,
            json!({"error": "Access denied: thread belongs to a different resource"})
        );

        let (status, body) = get_json(
            &router,
            "/api/agents/code-agent/threads/missing-thread/objective",
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body, json!({"error": "Thread not found"}));

        let (status, body) = get_json(
            &router,
            "/api/agents/missing-route-check-agent/threads/thread-exact/objective",
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body, json!({"error": "Agent not found"}));
        Ok(())
    }

    #[tokio::test]
    async fn suspended_runs_filter_agent_thread_resource_and_count_before_pagination()
    -> Result<(), Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let (router, pool) = reads_fixture(&db).await?;
        seed_thread(&pool, "thread-1", "local").await?;
        seed_thread(&pool, "thread-2", "local").await?;

        let created_a = DateTime::parse_from_rfc3339("2026-12-15T10:04:00Z")?.with_timezone(&Utc);
        let updated_a = DateTime::parse_from_rfc3339("2026-12-15T10:05:00Z")?.with_timezone(&Utc);
        let created_b = DateTime::parse_from_rfc3339("2026-12-15T10:01:00Z")?.with_timezone(&Utc);
        let updated_b = DateTime::parse_from_rfc3339("2026-12-15T10:02:00Z")?.with_timezone(&Utc);
        let created_f = DateTime::parse_from_rfc3339("2026-12-15T11:00:00Z")?.with_timezone(&Utc);
        let updated_f = DateTime::parse_from_rfc3339("2026-12-15T11:01:00Z")?.with_timezone(&Utc);

        seed_journal_run(
            &pool,
            "agentic-loop",
            "run-a",
            "local",
            suspended_snapshot(
                "code-agent",
                "thread-1",
                "local",
                "call-1",
                "ask_user",
                "approve deploy?",
                true,
            ),
            created_a,
            updated_a,
        )
        .await?;
        seed_journal_run(
            &pool,
            "durable-agentic-loop",
            "run-b",
            "local",
            suspended_snapshot(
                "code-agent",
                "thread-1",
                "local",
                "call-2",
                "search_web",
                "which repo?",
                false,
            ),
            created_b,
            updated_b,
        )
        .await?;
        seed_journal_run(
            &pool,
            "agentic-loop",
            "run-foreign",
            "local",
            suspended_snapshot(
                "other-agent",
                "thread-1",
                "local",
                "call-f",
                "tool_f",
                "foreign?",
                false,
            ),
            created_f,
            updated_f,
        )
        .await?;
        seed_journal_run(
            &pool,
            "agentic-loop",
            "run-other-thread",
            "local",
            suspended_snapshot(
                "code-agent",
                "thread-2",
                "local",
                "call-3",
                "tool_t",
                "other thread?",
                false,
            ),
            created_b,
            updated_b,
        )
        .await?;
        seed_journal_run(
            &pool,
            "agentic-loop",
            "run-other-resource",
            "foreign-res",
            suspended_snapshot(
                "code-agent",
                "thread-1",
                "foreign-res",
                "call-4",
                "tool_r",
                "other resource?",
                false,
            ),
            created_b,
            updated_b,
        )
        .await?;
        seed_journal_run(
            &pool,
            "agentic-loop",
            "run-success",
            "local",
            json!({"status": "success",
                "context": {"step-1": {"status": "success",
                    "suspendPayload": {"__agentId": "code-agent"}}}}),
            created_b,
            updated_b,
        )
        .await?;

        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_snapshot
                (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt")
            VALUES ('agentic-loop', 'legacy-only', 'local', $1, now(), now())"#,
        )
        .bind(suspended_snapshot(
            "code-agent",
            "thread-1",
            "local",
            "legacy-call",
            "ask_user",
            "legacy?",
            false,
        ))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_run_entries
                (workflow_name, run_id, seq, kind, step_id, payload)
            VALUES ('agentic-loop', 'run-a', 2, 'step-patch', 'step-1',
                '[{"op":"set","path":["suspendPayload","__workflow_meta","foreachOutput",1,"suspendPayload","toolCallSuspended","question"],"value":"updated question?"}]')"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"UPDATE public.scarlett_workflow_runs SET "lastSeq" = 2
               WHERE workflow_name = 'agentic-loop' AND run_id = 'run-a'"#,
        )
        .execute(&pool)
        .await?;

        let (status, body) = get_json(
            &router,
            "/api/agents/code-agent/suspended-runs?threadId=thread-1&resourceId=local&perPage=1&page=0",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["total"], json!(2));
        let runs = body["runs"].as_array().ok_or("runs array missing")?;
        assert_eq!(runs.len(), 1);
        let run = &runs[0];
        assert_eq!(run["runId"], json!("run-a"));
        assert_eq!(run["status"], json!("suspended"));
        assert_eq!(run["threadId"], json!("thread-1"));
        assert_eq!(run["resourceId"], json!("local"));
        assert_eq!(
            run["toolCalls"],
            json!([{
                "requiresApproval": false,
                "toolCallId": "call-1",
                "toolName": "ask_user",
                "suspendPayload": {"question": "updated question?"}
            }])
        );
        let suspended_at = run["suspendedAt"].as_str().ok_or("suspendedAt missing")?;
        assert_eq!(
            DateTime::parse_from_rfc3339(suspended_at)?.with_timezone(&Utc),
            updated_a
        );

        let (_, body) = get_json(
            &router,
            "/api/agents/code-agent/suspended-runs?threadId=thread-1&resourceId=local&perPage=1&page=1",
        )
        .await?;
        assert_eq!(body["total"], json!(2));
        assert_eq!(body["runs"][0]["runId"], json!("run-b"));

        let (_, body) = get_json(&router, "/api/agents/code-agent/suspended-runs").await?;
        assert_eq!(body["total"], json!(4));
        let ids: Vec<&str> = body["runs"]
            .as_array()
            .ok_or("runs array missing")?
            .iter()
            .map(|run| run["runId"].as_str().ok_or("runId missing"))
            .collect::<Result<_, _>>()?;
        assert_eq!(
            ids,
            vec!["run-a", "run-other-resource", "run-other-thread", "run-b"]
        );

        let stored = scarlett_runtime::pg::thread_session_store::suspended_runs_for_thread(
            &pool,
            "code-agent",
            None,
            Some("thread-1"),
            Some("local"),
        )
        .await?;
        let ids: Vec<_> = stored.iter().map(|run| run.run_id.as_str()).collect();
        assert_eq!(ids, ["run-a", "run-b"]);
        let canonical_thread: Option<String> = sqlx::query_scalar(
            "SELECT \"threadId\" FROM public.scarlett_workflow_runs \
             WHERE workflow_name = 'agentic-loop' AND run_id = 'run-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(canonical_thread.as_deref(), Some("thread-1"));
        assert_eq!(
            stored[0].snapshot.pointer(
                "/context/step-1/suspendPayload/__workflow_meta/foreachOutput/1/suspendPayload/toolCallSuspended/question"
            ),
            Some(&json!("updated question?"))
        );

        let (status, dated) = get_json(
            &router,
            "/api/agents/code-agent/suspended-runs?threadId=thread-1&resourceId=local&fromDate=2026-12-15T10:04:00Z&toDate=2026-12-15T10:04:00Z",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(dated["total"], 1);
        assert_eq!(dated["runs"][0]["runId"], "run-a");

        let (status, body) = get_json(
            &router,
            "/api/agents/code-agent/suspended-runs?threadId=thread-1&resourceId=foreign-res",
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            body,
            json!({"error": "Access denied: thread belongs to a different resource"})
        );

        let (status, body) = get_json(
            &router,
            "/api/agents/code-agent/suspended-runs?threadId=missing-thread",
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body, json!({"error": "Access denied: thread not found"}));

        let (status, body) =
            get_json(&router, "/api/agents/code-agent/suspended-runs?perPage=0").await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body,
            json!({"error": "Invalid query parameters",
                "issues": [{"field": "perPage", "message": "Too small: expected number to be >0"}]})
        );

        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_runs
               (workflow_name, run_id, "resourceId", "threadId", status, header, "lastSeq", "startStateSeq",
                "stateShared", "stateSeq", "statePatchCount", "statePatchBytes", "runToken",
                "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
               SELECT 'agentic-loop', 'extra-' || n, 'local', 'unrelated-thread', 'suspended', '{}', 0, 0,
                      false, 0, 0, 0, 'test-token', now(), now(), now(), now()
               FROM generate_series(1, 501) AS seq(n)"#,
        )
        .execute(&pool)
        .await?;
        let (status, body) = get_json(
            &router,
            "/api/agents/code-agent/suspended-runs?threadId=thread-1&resourceId=local&perPage=1&page=0",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["total"], 2);
        assert_eq!(body["runs"][0]["runId"], "run-a");

        let stored = scarlett_runtime::pg::thread_session_store::suspended_runs_for_thread(
            &pool,
            "code-agent",
            None,
            Some("thread-1"),
            Some("local"),
        )
        .await?;
        let ids: Vec<_> = stored.iter().map(|run| run.run_id.as_str()).collect();
        assert_eq!(ids, ["run-a", "run-b"]);
        Ok(())
    }
}
