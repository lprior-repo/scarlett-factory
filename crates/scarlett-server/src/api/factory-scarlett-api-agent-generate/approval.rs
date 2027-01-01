use super::native_json;
use axum::{
    Extension,
    body::Body,
    extract::{Path, Request},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use scarlett_runtime::turn::responses_tool_loop::{Decision, Step};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::super::factory_scarlett_api_agent_subscribe::ThreadRunGuard;

pub(in crate::units) struct Reservation {
    guard: ThreadRunGuard,
    started: Arc<AtomicBool>,
}

impl Reservation {
    pub(super) fn start(self) -> ThreadRunGuard {
        self.started.store(true, Ordering::Release);
        self.guard
    }
}

pub(in crate::units) use scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_APPROVAL as WORKFLOW;
const MAX_SNAPSHOT_BYTES: usize = 4 * 1024 * 1024;
const DENIED: &str = "Tool call was not approved by the user";

pub(super) fn needs_approval(config: &Value, name: &str) -> bool {
    config.get("requireToolApproval").and_then(Value::as_bool) == Some(true)
        || config
            .pointer("/defaultOptions/requireToolApproval")
            .and_then(Value::as_bool)
            == Some(true)
        || config
            .get("approvalTools")
            .and_then(Value::as_array)
            .is_some_and(|tools| tools.iter().any(|tool| tool.as_str() == Some(name)))
        || config
            .get("tools")
            .and_then(Value::as_object)
            .is_some_and(|tools| {
                tools.values().any(|tool| {
                    tool.get("id").and_then(Value::as_str) == Some(name)
                        && tool.get("requireApproval").and_then(Value::as_bool) == Some(true)
                })
            })
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::units) struct Cursor {
    pub owner: String,
    pub agent_id: String,
    pub run_id: String,
    pub input: Value,
    pub stream: bool,
    pub round: usize,
    pub wire: Value,
    pub response: Value,
    pub calls: Vec<Value>,
    pub text: String,
    pub positions: Vec<usize>,
    pub protected: Vec<String>,
    pub status: String,
    pub claim: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<super::network::PendingTool>,
}
impl Cursor {
    pub fn pending(&self) -> impl Iterator<Item = &Value> {
        self.calls
            .iter()
            .filter(|c| c["requiresApproval"] == true && c["approved"].is_null())
    }
    pub fn output(&self) -> Value {
        let pending: Vec<_> = self.pending().collect();
        let calls=pending.iter().map(|call|json!({"type":"tool-call","runId":self.run_id,"from":"AGENT","payload":call})).collect::<Vec<_>>();
        json!({"runId":self.run_id,"finishReason":"suspended","text":"","toolCalls":calls,"toolResults":[],"suspendPayload":{"requireToolApproval":pending.first()},"steps":[{"finishReason":"suspended","toolCalls":calls,"toolResults":[]}]})
    }
    pub fn stream_output(&self) -> String {
        let mut out = String::new();
        for call in self.pending() {
            super::stream::event(
                &mut out,
                json!({"type":"tool-call-approval","runId":self.run_id,"from":"AGENT","payload":call}),
            );
        }
        super::stream::event(
            &mut out,
            json!({"type":"finish","runId":self.run_id,"from":"AGENT","payload":{"finishReason":"suspended","suspendPayload":{"requireToolApproval":self.pending().next()}}}),
        );
        out.push_str("data: [DONE]\n\n");
        out
    }
}

pub(in crate::units) struct Gate {
    pool: PgPool,
    owner: String,
    agent_id: String,
    input: Value,
    protected: Vec<String>,
    pub round: usize,
    previous: Option<String>,
    decisions: Vec<Value>,
}
impl Gate {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        pool: &PgPool,
        owner: &str,
        agent_id: &str,
        run_id: &str,
        model: &str,
        input: &Value,
        agent: &Value,
        tools: &[Value],
        resume: Option<&Cursor>,
    ) -> Option<Self> {
        let protected: Vec<_> = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .filter(|name| {
                input["requireToolApproval"] == true
                    || needs_approval(agent, name)
                    || resume.is_some_and(|state| state.protected.iter().any(|n| n == name))
            })
            .map(str::to_owned)
            .collect();
        if protected.is_empty() && resume.is_none() {
            return None;
        }
        let mut saved = json!({"model":model,"runId":run_id});
        for key in [
            "messages",
            "memory",
            "activeTools",
            "versions",
            "requireToolApproval",
        ] {
            if let Some(v) = input.get(key) {
                saved[key] = v.clone();
            }
        }
        if saved["memory"].is_object()
            && super::memory::read_only_requested(&input["memory"], &agent["memory"])
        {
            saved["memory"]["readOnly"] = Value::Bool(true);
        }
        let decisions = resume.map_or_else(Vec::new, |state| {
            state
                .calls
                .iter()
                .filter(|call| call["approved"].is_boolean())
                .map(|call| {
                    let mut decision = json!({
                    "id": call["toolCallId"],
                    "name": call["toolName"],
                    "approved": call["approved"],
                            "reason": call["reason"],
                        });
                    if let Some(result) = call.get("executionResult") {
                        decision["executionResult"] = result.clone();
                    }
                    decision
                })
                .collect()
        });
        Some(Self {
            pool: pool.clone(),
            owner: owner.to_owned(),
            agent_id: agent_id.to_owned(),
            input: saved,
            protected,
            round: resume.map_or(1, |state| state.round),
            previous: resume.and_then(|state| state.claim.clone()),
            decisions,
        })
    }
    pub fn call_decision(
        &self,
        round: usize,
        call_id: &str,
        name: &str,
    ) -> Option<Result<(), String>> {
        if round == self.round
            && let Some(call) = self
                .decisions
                .iter()
                .find(|call| call["id"] == call_id && call["name"] == name)
        {
            return Some(if call["approved"] == true {
                Ok(())
            } else {
                Err(call["reason"].as_str().unwrap_or(DENIED).to_owned())
            });
        }
        None
    }

    pub fn executed_result(
        &self,
        round: usize,
        id: &str,
        name: &str,
    ) -> Option<Result<Value, String>> {
        if round != self.round {
            return None;
        }
        self.decisions
            .iter()
            .find(|call| call["id"] == id && call["name"] == name)
            .and_then(|call| call.get("executionResult"))
            .map(|result| {
                if result["ok"] == true {
                    Ok(result["value"].clone())
                } else {
                    Err(result["error"]
                        .as_str()
                        .unwrap_or("Tool execution failed")
                        .to_owned())
                }
            })
    }

    pub async fn release_checkpoint(&self) -> Result<(), sqlx::Error> {
        let Some(token) = self.previous.as_deref() else {
            return Ok(());
        };
        let run_id = self.input["runId"]
            .as_str()
            .ok_or_else(|| sqlx::Error::Protocol("Active approval claim has no run id".into()))?;
        release(&self.pool, run_id, token).await
    }

    pub async fn persist_executed(
        &self,
        round: usize,
        id: &str,
        name: &str,
        result: &Result<Value, String>,
    ) -> Result<(), sqlx::Error> {
        let token = self.previous.as_deref().ok_or_else(|| {
            sqlx::Error::Protocol("Approved tool result has no active claim".into())
        })?;
        let run_id = self.input["runId"].as_str().unwrap_or_default();
        let mut tx = self.pool.begin().await?;
        let mut state = sqlx::query_scalar::<_, sqlx::types::Json<Cursor>>(
            r#"SELECT snapshot FROM public.scarlett_workflow_snapshot
               WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3
                 AND snapshot->>'status'='resuming' FOR UPDATE"#,
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .bind(token)
        .fetch_optional(&mut *tx)
        .await?
        .map(|row| row.0)
        .ok_or_else(|| {
            sqlx::Error::Protocol(
                "Approval execution checkpoint no longer matches the active claim".into(),
            )
        })?;
        if round != state.round {
            return Err(sqlx::Error::Protocol(
                "Approved tool result belongs to a different approval round".into(),
            ));
        }
        let call = state
            .calls
            .iter_mut()
            .find(|call| {
                call["toolCallId"] == id && call["toolName"] == name && call["approved"] == true
            })
            .ok_or_else(|| {
                sqlx::Error::Protocol(
                    "Approved tool call is missing from the active checkpoint".into(),
                )
            })?;
        if call.get("executionResult").is_some() {
            return Err(sqlx::Error::Protocol(
                "Approved tool call already has a persisted execution result".into(),
            ));
        }
        call["executionResult"] = match result {
            Ok(value) => json!({"ok":true,"value":value}),
            Err(error) => json!({"ok":false,"error":error}),
        };
        let snapshot = state.snapshot()?;
        let changed = sqlx::query(
            r#"UPDATE public.scarlett_workflow_snapshot SET snapshot=$3,"updatedAt"=now(),"updatedAtZ"=now()
               WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$4
                 AND snapshot->>'status'='resuming'"#,
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .bind(sqlx::types::Json(snapshot))
        .bind(token)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(sqlx::Error::Protocol(
                "Approval execution checkpoint changed before result persistence".into(),
            ));
        }
        tx.commit().await
    }

    pub fn decision(&self, round: usize, id: &str, name: &str) -> Decision<'_> {
        if round == self.round
            && let Some(call) = self
                .decisions
                .iter()
                .find(|call| call["id"] == id && call["name"] == name)
        {
            return if call["approved"] == true {
                Decision::Execute
            } else {
                Decision::Deny(call["reason"].as_str().unwrap_or(DENIED))
            };
        }
        if self.protected.iter().any(|n| n == name) {
            Decision::Suspend
        } else {
            Decision::Execute
        }
    }
    pub(super) async fn suspend_generate(
        &self,
        step: Step,
        round: usize,
        headers: &HeaderMap,
    ) -> Result<Value, Response> {
        let invalid = || super::response_text::invalid_response(headers);
        let mut calls = Vec::new();
        for item in step.response["output"]
            .as_array()
            .ok_or_else(invalid)?
            .iter()
            .filter(|v| v["type"] == "function_call")
        {
            let id = item["call_id"].as_str().ok_or_else(invalid)?;
            let name = item["name"].as_str().ok_or_else(invalid)?;
            let args: Value = serde_json::from_str(item["arguments"].as_str().ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
            if id.is_empty()
                || !item["id"].is_string()
                || calls.iter().any(|c: &Value| c["toolCallId"] == id)
            {
                return Err(invalid());
            }
            calls.push(json!({"toolCallId":id,"toolName":name,"args":args}));
        }
        let state = self
            .save(round, step.request_body, step.response, calls, None)
            .await
            .map_err(|e| storage_error(e, headers))?;
        Ok(state.output())
    }
    pub(super) async fn save(
        &self,
        round: usize,
        wire: Value,
        response: Value,
        mut calls: Vec<Value>,
        stream: Option<(String, Vec<usize>)>,
    ) -> Result<Cursor, sqlx::Error> {
        for call in &mut calls {
            call["requiresApproval"] =
                json!(self.protected.iter().any(|name| call["toolName"] == *name));
        }
        let is_stream = stream.is_some();
        let (text, positions) = stream.unwrap_or_default();
        let run_id = self.input["runId"].as_str().unwrap_or_default();
        let state = Cursor {
            owner: self.owner.clone(),
            agent_id: self.agent_id.clone(),
            run_id: run_id.to_owned(),
            input: self.input.clone(),
            stream: is_stream,
            round,
            wire,
            response,
            calls,
            text,
            positions,
            protected: self.protected.clone(),
            status: "suspended".into(),
            claim: None,
            network: None,
        };
        state.persist(&self.pool, self.previous.as_deref()).await?;
        Ok(state)
    }
}

impl Cursor {
    fn snapshot(&self) -> Result<Value, sqlx::Error> {
        let snapshot =
            serde_json::to_value(self).map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
        if snapshot.to_string().len() > MAX_SNAPSHOT_BYTES {
            return Err(sqlx::Error::Protocol(
                "Approval cursor exceeds size limit".into(),
            ));
        }
        Ok(snapshot)
    }

    pub(super) async fn persist<'e>(
        &self,
        executor: impl sqlx::PgExecutor<'e>,
        previous: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        let snapshot = self.snapshot()?;
        let changed=sqlx::query(r#"INSERT INTO public.scarlett_workflow_snapshot AS existing (workflow_name,run_id,"resourceId",snapshot,"createdAt","updatedAt") VALUES ($1,$2,$3,$4,now(),now())
 ON CONFLICT(workflow_name,run_id) DO UPDATE SET snapshot=excluded.snapshot,"updatedAt"=now(),"updatedAtZ"=now() WHERE existing.snapshot->>'claim'=$5 AND existing.snapshot->>'status'='resuming'"#)
 .bind(WORKFLOW).bind(&self.run_id).bind(self.input.pointer("/memory/resource").and_then(Value::as_str)).bind(snapshot).bind(previous).execute(executor).await?;
        if changed.rows_affected() != 1 {
            return Err(sqlx::Error::Protocol(
                "Run already has a pending approval".into(),
            ));
        }
        Ok(())
    }
}

pub(in crate::units) fn storage_error(error: sqlx::Error, headers: &HeaderMap) -> Response {
    tracing::warn!(%error,"Agent approval persistence failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Error persisting agent approval"}),
        headers,
    )
}

#[derive(Debug, thiserror::Error)]
pub(in crate::units) enum ClaimError {
    #[error("No suspended run")]
    Missing,
    #[error("Thread belongs to a different resource")]
    ForeignThread,
    #[error("Tool call is not pending approval")]
    Conflict,
    #[error("{NETWORK_RESUME_UNCERTAIN}")]
    NetworkResumeUncertain,
    #[error("Could not reserve the native run")]
    Admission(Box<Response>),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

pub(in crate::units) async fn claim(
    pool: &PgPool,
    owner: &str,
    agent: &str,
    body: &Value,
    approved: bool,
) -> Result<Cursor, ClaimError> {
    claim_for(pool, owner, agent, body, approved, None)
        .await
        .map(|(state, _)| state)
}

async fn claim_for(
    pool: &PgPool,
    owner: &str,
    agent: &str,
    body: &Value,
    approved: bool,
    native: Option<(bool, &super::ProjectReads, &HeaderMap)>,
) -> Result<(Cursor, Option<ThreadRunGuard>), ClaimError> {
    let run_id = body["runId"].as_str();
    let thread = body["threadId"]
        .as_str()
        .or_else(|| body.pointer("/memory/thread/id").and_then(Value::as_str))
        .or_else(|| body.pointer("/memory/thread").and_then(Value::as_str));
    let resource = body["resourceId"]
        .as_str()
        .or_else(|| body.pointer("/memory/resource").and_then(Value::as_str));
    let call_id = body["toolCallId"].as_str();
    let mut tx = pool.begin().await?;
    if thread.is_some() && resource.is_some() {
        let current = sqlx::query_scalar::<_, String>(
            r#"SELECT "resourceId" FROM scarlett_threads WHERE id=$1 FOR SHARE"#,
        )
        .bind(thread)
        .fetch_optional(&mut *tx)
        .await?;
        if current.as_deref().is_some_and(|id| Some(id) != resource) {
            return Err(ClaimError::ForeignThread);
        }
    }
    let mut rows=sqlx::query_scalar::<_,sqlx::types::Json<Cursor>>(r#"SELECT snapshot FROM public.scarlett_workflow_snapshot
 WHERE workflow_name=$1 AND snapshot->>'owner'=$2 AND snapshot->>'agentId'=$3 AND snapshot->>'status' IN ('suspended','resuming','retryable')
 AND ($4::text IS NULL OR run_id=$4) AND ($5::text IS NULL OR COALESCE(snapshot#>>'{input,memory,thread,id}',snapshot#>>'{input,memory,thread}')=$5)
 AND ($6::text IS NULL OR "resourceId"=$6)
 AND ($4 IS NOT NULL OR snapshot->'calls' @> jsonb_build_array(jsonb_build_object('toolCallId',$7::text)))
 ORDER BY run_id LIMIT 2 FOR UPDATE"#).bind(WORKFLOW).bind(owner).bind(agent).bind(run_id).bind(thread).bind(resource).bind(call_id).fetch_all(&mut *tx).await?;
    let mut state = rows.pop().ok_or(ClaimError::Missing)?.0;
    let mode_matches = match native {
        Some((stream, _, _)) => state.network.is_none() && state.stream == stream,
        None => state.stream && state.network.is_some(),
    };
    if !rows.is_empty() || !mode_matches {
        return Err(ClaimError::Conflict);
    }
    if native.is_some() {
        check_native_thread(&mut tx, &state).await?;
    }
    if state.status == "resuming" {
        return Err(ClaimError::NetworkResumeUncertain);
    }
    if state.status != "suspended" {
        return Err(ClaimError::Conflict);
    }
    let index = if let Some(id) = call_id {
        state.calls.iter().position(|c| c["toolCallId"] == id)
    } else if state.pending().count() == 1 {
        state
            .calls
            .iter()
            .position(|c| c["requiresApproval"] == true && c["approved"].is_null())
    } else {
        None
    }
    .ok_or(ClaimError::Conflict)?;
    let call = &mut state.calls[index];
    if call["requiresApproval"] != true || !call["approved"].is_null() {
        return Err(ClaimError::Conflict);
    }
    call["approved"] = approved.into();
    if !approved {
        call["reason"] = body
            .get("reason")
            .or_else(|| body.pointer("/resumeData/reason"))
            .cloned()
            .unwrap_or_default();
    }
    let mut reservation = None;
    if state.pending().next().is_none() {
        if let Some((_, storage, headers)) = native {
            let model = state.input["model"].as_str().ok_or(ClaimError::Conflict)?;
            reservation = Some(
                super::queue::direct(storage, agent, &state.input, &state.run_id, model, headers)
                    .map_err(|response| ClaimError::Admission(Box::new(response)))?,
            );
        }
        state.status = "resuming".into();
        state.claim = Some(uuid::Uuid::new_v4().to_string());
    }
    let snapshot = state.snapshot()?;
    let rollback_index = reservation.is_some().then(|| index.to_string());
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot
           SET snapshot=CASE WHEN $4::text IS NULL THEN $3::jsonb ELSE
               $3::jsonb || jsonb_build_object('rollbackIndex',$4::text,
                 'rollbackCall',snapshot#>ARRAY['calls',$4::text]) END,
               "updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'status'='suspended'"#,
    )
    .bind(WORKFLOW)
    .bind(&state.run_id)
    .bind(sqlx::types::Json(snapshot))
    .bind(rollback_index)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(ClaimError::Conflict);
    }
    tx.commit().await?;
    Ok((state, reservation))
}

async fn restore_before_execution(
    pool: &PgPool,
    run_id: &str,
    claim: Option<&str>,
) -> Result<(), sqlx::Error> {
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot
           SET snapshot=jsonb_set(snapshot - 'rollbackIndex' - 'rollbackCall',
                       ARRAY['calls',snapshot->>'rollbackIndex'],snapshot->'rollbackCall')
                       || '{"status":"suspended","claim":null}'::jsonb,
               "updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3
             AND snapshot->>'status'='resuming' AND snapshot ? 'rollbackCall'"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(claim)
    .execute(pool)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(sqlx::Error::Protocol(
            "Could not restore the pending approval decision".into(),
        ));
    }
    Ok(())
}

async fn check_native_thread(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    state: &Cursor,
) -> Result<(), ClaimError> {
    let thread = state
        .input
        .pointer("/memory/thread/id")
        .and_then(Value::as_str)
        .or_else(|| {
            state
                .input
                .pointer("/memory/thread")
                .and_then(Value::as_str)
        });
    let resource = state
        .input
        .pointer("/memory/resource")
        .and_then(Value::as_str);
    let (Some(thread), Some(resource)) = (thread, resource) else {
        return Ok(());
    };
    let owner = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "resourceId" FROM scarlett_threads WHERE id=$1 FOR SHARE"#,
    )
    .bind(thread)
    .fetch_optional(&mut **tx)
    .await?;
    match owner {
        Some(Some(owner)) if owner == resource => Ok(()),
        None if super::memory::read_only_requested(&state.input["memory"], &Value::Null) => Ok(()),
        _ => Err(ClaimError::ForeignThread),
    }
}

pub(in crate::units) async fn decide_native(
    Extension(storage): Extension<super::ProjectReads>,
    Path(agent): Path<String>,
    judge: Option<Extension<super::super::factory_stored_judge_runtime::StoredJudgeConfig>>,
    #[cfg(test)] endpoint: Option<Extension<super::ProviderEndpointOverride>>,
    request: Request,
) -> Response {
    let Ok(auth) = super::resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    };
    let action = super::parse_path(request.uri().path()).map(|(_, action)| action);
    let (approved, stream) = match action {
        Some("approve-tool-call") => (true, true),
        Some("decline-tool-call") => (false, true),
        Some("approve-tool-call-generate") => (true, false),
        Some("decline-tool-call-generate") => (false, false),
        _ => return super::plain_not_found(request.headers()),
    };
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 4_718_592).await else {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            &parts.headers,
        );
    };
    if bytes.is_empty() {
        return super::super::factory_scarlett_api_agents::root_not_expected(
            "undefined",
            &parts.headers,
        );
    }
    let input = match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(input)) => Value::Object(input),
        Ok(value) => {
            return super::super::factory_scarlett_api_agents::root_not_object(
                &value,
                &parts.headers,
            );
        }
        Err(error) => {
            return super::super::factory_scarlett_api_agents::malformed_json(
                &bytes,
                &error,
                &parts.headers,
            );
        }
    };
    let issues: Vec<Value> = ["runId", "toolCallId"]
        .into_iter()
        .filter_map(|field| {
            super::super::factory_scarlett_api_agents::string_schema_issue(field, input.get(field))
        })
        .collect();
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &parts.headers,
        );
    }
    for (field, message) in [
        ("runId", "Run id is required"),
        ("toolCallId", "Tool call id is required"),
    ] {
        if input[field].as_str().is_some_and(str::is_empty) {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":message}),
                &parts.headers,
            );
        }
    }
    let headers = parts.headers.clone();
    let execution = tokio::spawn(async move {
        match claim_for(
            &storage.pool,
            &auth.user_id,
            &agent,
            &input,
            approved,
            Some((stream, &storage, &parts.headers)),
        )
        .await
        {
            Ok((state, Some(guard))) => {
                let started = Arc::new(AtomicBool::new(false));
                let pool = storage.pool.clone();
                let headers = parts.headers.clone();
                let run_id = state.run_id.clone();
                let claim = state.claim.clone();
                let response = super::dispatch(
                    storage,
                    judge,
                    #[cfg(test)]
                    endpoint,
                    Request::from_parts(parts, Body::empty()),
                    Some(state),
                    Some(Reservation {
                        guard,
                        started: Arc::clone(&started),
                    }),
                )
                .await;
                if !started.load(Ordering::Acquire)
                    && let Err(error) =
                        restore_before_execution(&pool, &run_id, claim.as_deref()).await
                {
                    return storage_error(error, &headers);
                }
                response
            }
            Ok((state, None)) if stream => {
                let mut response = super::super::native_raw_json(
                    StatusCode::OK,
                    Body::from(state.stream_output()),
                    &parts.headers,
                );
                response.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/event-stream"),
                );
                response
            }
            Ok((state, None)) => native_json(StatusCode::OK, state.output(), &parts.headers),
            Err(ClaimError::Admission(response)) => *response,
            Err(ClaimError::Database(error)) => storage_error(error, &parts.headers),
            Err(ClaimError::Missing | ClaimError::ForeignThread) => native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"No suspended run"}),
                &parts.headers,
            ),
            Err(_) => native_json(
                StatusCode::CONFLICT,
                json!({"error":"Approval no longer pending"}),
                &parts.headers,
            ),
        }
    });
    match execution.await {
        Ok(response) => response,
        Err(error) => {
            tracing::error!(%error, "Agent approval execution stopped");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Agent approval execution failed"}),
                &headers,
            )
        }
    }
}

pub(in crate::units) const NETWORK_RESUME_UNCERTAIN: &str = "This run was interrupted or is still being processed. The approved tool may have taken effect.";

pub(in crate::units) async fn network_resume_pending(
    pool: &PgPool,
    agent_id: &str,
    run_id: &str,
    owner: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_snapshot
           WHERE workflow_name=$1 AND run_id=$2 AND (snapshot::jsonb)->>'agentId'=$3
             AND (snapshot::jsonb)->>'owner'=$4 AND (snapshot::jsonb)->>'status'='resuming'
             AND jsonb_typeof((snapshot::jsonb)->'network')='object')"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(agent_id)
    .bind(owner)
    .fetch_one(pool)
    .await
}

pub(super) async fn mark_network_execution_started(
    pool: &PgPool,
    run_id: &str,
    token: &str,
) -> Result<(), sqlx::Error> {
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot
           SET snapshot=snapshot || jsonb_build_object('executionStarted',true,'executionOwner',$3::text),
               "updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3
             AND snapshot->>'status'='resuming' AND snapshot#>>'{calls,0,approved}'='true'
             AND NOT snapshot ? 'executionStarted'"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(token)
    .execute(pool)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(sqlx::Error::Protocol(
            "Network tool execution is already started or its claim expired".into(),
        ));
    }
    Ok(())
}

pub(super) async fn persist_network_executed(
    pool: &PgPool,
    run_id: &str,
    token: &str,
    call_id: &str,
    tool_name: &str,
    result: &Result<Value, String>,
) -> Result<(), sqlx::Error> {
    let result = match result {
        Ok(value) => json!({"ok":true,"value":value}),
        Err(error) => json!({"ok":false,"error":error}),
    };
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot
           SET snapshot=jsonb_set(snapshot,'{calls,0,executionResult}',$6::jsonb),
               "updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3
             AND snapshot->>'status'='resuming' AND snapshot->>'executionOwner'=$3
             AND snapshot#>>'{calls,0,toolCallId}'=$4 AND snapshot#>>'{calls,0,toolName}'=$5
             AND snapshot#>'{calls,0,executionResult}' IS NULL
             AND octet_length(jsonb_set(snapshot,'{calls,0,executionResult}',$6::jsonb)::text) <= $7"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(token)
    .bind(call_id)
    .bind(tool_name)
    .bind(result)
    .bind(MAX_SNAPSHOT_BYTES as i64)
    .execute(pool)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(sqlx::Error::Protocol(
            "Network tool result could not be persisted under the active claim".into(),
        ));
    }
    Ok(())
}

pub(in crate::units) async fn release<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    run_id: &str,
    token: &str,
) -> Result<(), sqlx::Error> {
    let changed = sqlx::query("DELETE FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3 AND snapshot->>'status'='resuming'").bind(WORKFLOW).bind(run_id).bind(token).execute(executor).await?;
    if changed.rows_affected() != 1 {
        return Err(sqlx::Error::Protocol(
            "Active approval checkpoint no longer matches the claim".into(),
        ));
    }
    Ok(())
}
