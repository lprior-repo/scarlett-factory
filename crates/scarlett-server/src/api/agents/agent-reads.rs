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

use super::{ProjectReads, agents, native_json};
use scarlett_runtime::pg::memory_api::MemoryScope;

fn request_scope(
    request: &Request,
    headers: &axum::http::HeaderMap,
) -> Result<MemoryScope, Response> {
    request
        .extensions()
        .get::<super::contract::ProjectScope>()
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
    if let Some(response) = agents::route_gate_failure(&request) {
        return response;
    }
    if !agents::agent_is_registered(&agent_id) {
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
    if let Some(response) = agents::route_gate_failure(&request) {
        return response;
    }
    let Ok(auth) = super::request_auth::resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    };
    if !agents::agent_is_registered(&agent_id) {
        match super::stored_agents::get_resolved_in(
            &storage.pool,
            super::contract::agent_api::stored_scope::StoredScope::of(request.extensions()),
            &agent_id,
            "published",
        )
        .await
        {
            Ok(Some(config))
                if config["status"] == "published"
                    && super::agent_generate::visible(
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
    let approvals=sqlx::query_as::<_,(String,Option<String>,Option<String>,DateTime<Utc>,Option<Value>,Option<String>)>(r#"WITH candidates AS MATERIALIZED (
      SELECT run_id,"resourceId",COALESCE(snapshot#>>'{input,memory,thread,id}',snapshot#>>'{input,memory,thread}') AS thread,
        COALESCE("updatedAtZ","updatedAt" AT TIME ZONE 'UTC') AS updated,
        snapshot->>'round' AS round,
        CASE WHEN snapshot->>'status'='resuming' THEN jsonb_build_array(snapshot->'rollbackCall') ELSE
          jsonb_path_query_array(snapshot,'$.calls[*] ? (@.requiresApproval == true && (!exists(@.approved) || @.approved == null) && (!exists(@.executionUncertain) || @.executionUncertain != true))') END AS calls
      FROM public.scarlett_workflow_snapshot AS approval
      WHERE workflow_name=$1 AND ((snapshot->>'status'='suspended' AND
          jsonb_path_exists(snapshot,'$.calls[*] ? (@.requiresApproval == true && (!exists(@.approved) || @.approved == null) && (!exists(@.executionUncertain) || @.executionUncertain != true))'))
          OR (snapshot->>'status'='resuming'
          AND snapshot ? 'rollbackCall' AND NOT snapshot ? 'executionStarted'
          AND EXISTS (SELECT 1 FROM public.scarlett_workflow_snapshot AS journal
            WHERE journal.workflow_name='native-agent-stream' AND journal.run_id=approval.run_id
              AND journal.snapshot->>'owner'=$2 AND journal.snapshot->>'agentId'=$3
              AND journal.snapshot->>'orgId'=$8 AND journal.snapshot->>'projectId'=$9
              AND journal.snapshot->>'status' IN ('running','suspended','aborted','resuming')
              AND journal.snapshot->>'replayTruncated' IS DISTINCT FROM 'true')
          AND snapshot#>>'{rollbackCall,requiresApproval}'='true'
          AND snapshot#>>'{rollbackCall,approved}' IS NULL
          AND snapshot#>>'{rollbackCall,executionUncertain}' IS DISTINCT FROM 'true'
          AND (snapshot->>'claimExpiresAt')::bigint <= floor(extract(epoch FROM clock_timestamp())*1000)::bigint))
        AND snapshot->>'owner'=$2 AND snapshot->>'agentId'=$3
        AND snapshot->>'orgId'=$8 AND snapshot->>'projectId'=$9
        AND ($4::text IS NULL OR "resourceId"=$4)
        AND ($5::text IS NULL OR COALESCE(snapshot#>>'{input,memory,thread,id}',snapshot#>>'{input,memory,thread}')=$5)
        AND ($6::timestamptz IS NULL OR "createdAt" AT TIME ZONE 'UTC'>=$6)
        AND ($7::timestamptz IS NULL OR "createdAt" AT TIME ZONE 'UTC'<=$7)
      ORDER BY "createdAt" DESC,run_id LIMIT 501)
      SELECT run_id,"resourceId",thread,updated,CASE WHEN sum(octet_length(calls::text)) OVER()<=8388608 THEN calls END,round
      FROM candidates ORDER BY updated DESC,run_id"#)
      .bind(super::agent_generate::approval::WORKFLOW).bind(owner).bind(agent_id).bind(resource_id).bind(thread_id).bind(from_date).bind(to_date).bind(tenant.org_id()).bind(tenant.project_id().to_string()).fetch_all(pool).await?;
    if approvals.len() + rows.len() > 500 {
        return Err(SuspendedWorkflowReadError::Budget);
    }
    for (run_id, resource, thread, updated, calls, round) in approvals {
        let mut calls = calls.ok_or(SuspendedWorkflowReadError::Budget)?;
        let index = total;
        total += 1;
        if range.as_ref().is_some_and(|page| !page.contains(&index)) {
            continue;
        }
        if let (Some(round), Some(calls)) = (round.and_then(|value| value.parse().ok()), calls.as_array_mut()) {
            super::agent_generate::approval::bind_legacy_calls(&run_id, round, calls);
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
#[path = "agent-reads-scope-tests.rs"]
mod scope_tests;

#[cfg(test)]
#[path = "agent-reads-tests.rs"]
mod tests;
