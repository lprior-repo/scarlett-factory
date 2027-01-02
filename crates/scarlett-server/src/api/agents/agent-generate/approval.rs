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
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[path = "approval/claims.rs"]
mod claims;
pub(in crate::units) use claims::{
    ClaimError, RESUME_UNCERTAIN, abort_approval, claim, mark_execution_started,
    persist_network_executed, release, renew_execution, resume_uncertain,
};
use claims::{claim_for, restore_before_execution};

use super::super::agent_subscribe::ThreadRunGuard;

pub(in crate::units) struct Reservation {
    guard: ThreadRunGuard,
    started: Arc<AtomicBool>,
}

struct PendingRestore {
    pool: PgPool,
    run_id: String,
    claim: Option<String>,
    tenant: scarlett_runtime::pg::memory_api::MemoryScope,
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

fn arguments_digest(mut args: Value) -> String {
    args.sort_all_objects();
    format!("{:x}", Sha256::digest(args.to_string()))
}

pub(in crate::units) fn bind_legacy_calls(run_id: &str, round: usize, calls: &mut [Value]) {
    for call in calls {
        if call.is_object() && call["requiresApproval"] == true && call["approvalBinding"].is_null() {
            let nonce = format!("legacy:{run_id}:{}", call["toolCallId"]);
            bind_call(call, round, nonce);
        }
    }
}

fn bind_call(call: &mut Value, round: usize, nonce: String) {
    let digest = arguments_digest(call["args"].clone());
    call["approvalBinding"] = json!({
        "round": round,
        "toolName": call["toolName"],
        "argumentsDigest": digest,
        "nonce": nonce,
    });
}

fn same_call(left: &Value, right: &Value) -> bool {
    left["toolCallId"] == right["toolCallId"] && left["toolName"] == right["toolName"]
        && left["args"] == right["args"]
}

pub(super) fn global_approval(config: &Value) -> bool {
    config.get("requireToolApproval").and_then(Value::as_bool) == Some(true)
        || config
            .pointer("/defaultOptions/requireToolApproval")
            .and_then(Value::as_bool)
            == Some(true)
}

pub(in crate::units) fn needs_approval(config: &Value, name: &str) -> bool {
    global_approval(config)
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

#[derive(Clone, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub completed_steps: Vec<Step>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_round: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delivered: Vec<super::super::agent_subscribe::FollowUp>,
}
impl Cursor {
    pub fn pending(&self) -> impl Iterator<Item = &Value> {
        self.calls
            .iter()
            .filter(|c| c["requiresApproval"] == true && c["approved"].is_null() && c.get("executionResult").is_none())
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
        let mut payload = json!({"finishReason":"suspended","suspendPayload":{"requireToolApproval":self.pending().next()}});
        let memory = &self.input["memory"];
        let thread = memory.pointer("/thread/id").and_then(Value::as_str)
            .or_else(|| memory.get("thread").and_then(Value::as_str));
        let resource = memory.get("resource").and_then(Value::as_str);
        if let (Some(thread), Some(resource)) = (thread, resource) {
            payload["threadId"] = json!(thread);
            payload["resourceId"] = json!(resource);
            payload["response"] = json!({"threadId":thread,"resourceId":resource});
        }
        super::stream::event(
            &mut out,
            json!({"type":"finish","runId":self.run_id,"from":"AGENT","payload":payload}),
        );
        out.push_str("data: [DONE]\n\n");
        out
    }
}

pub(in crate::units) struct Gate {
    pool: PgPool,
    tenant: scarlett_runtime::pg::memory_api::MemoryScope,
    owner: String,
    agent_id: String,
    input: Value,
    protected: Vec<String>,
    pub round: usize,
    previous: Option<String>,
    decisions: Vec<Value>,
    completed_steps: Vec<Step>,
    execution: tokio::sync::Mutex<Option<String>>,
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
        tenant: &scarlett_runtime::pg::memory_api::MemoryScope,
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
            "structuredOutput",
        ] {
            if let Some(v) = input.get(key) {
                saved[key] = v.clone();
            }
        }
        saved["requestContext"] = super::preparation::snapshot_context(input.get("requestContext"));
        if saved["memory"].is_object() {
            let read_only = super::memory::read_only_requested(&input["memory"], &agent["memory"]);
            saved["memory"]["readOnly"] = Value::Bool(read_only);
            if saved["memory"]["options"].is_object() {
                saved["memory"]["options"]["readOnly"] = Value::Bool(read_only);
            }
            if saved["memory"].pointer("/config/options").is_some_and(Value::is_object) {
                saved["memory"]["config"]["options"]["readOnly"] = Value::Bool(read_only);
            }
        }
        let decisions = resume.map_or_else(Vec::new, |state| {
            state
                .calls
                .iter()
                .filter(|call| call["approved"].is_boolean()
                    || call.get("executionResult").is_some()
                    || (call["requiresApproval"] == false
                        && !protected.iter().any(|name| call["toolName"] == *name)))
                .cloned()
                .collect()
        });
        let previous = resume.and_then(|state| state.claim.clone());
        Some(Self {
            pool: pool.clone(),
            tenant: tenant.clone(),
            owner: owner.to_owned(),
            agent_id: agent_id.to_owned(),
            input: saved,
            protected,
            round: resume.map_or(1, |state| state.round),
            previous,
            decisions,
            completed_steps: resume.map_or_else(Vec::new, |state| state.completed_steps.clone()),
            execution: tokio::sync::Mutex::new(None),
        })
    }
    fn recorded_call(&self, round: usize, id: &str, name: &str, arguments: &str) -> Option<&Value> {
        if round != self.round || self.decisions.is_empty() {
            return None;
        }
        let args: Value = serde_json::from_str(arguments).ok()?;
        self.decisions.iter().find(|call| matches_arguments(call, id, name, &args))
    }

    pub fn call_decision(&self, round: usize, id: &str, name: &str, arguments: &str) -> bool {
        self.recorded_call(round, id, name, arguments).is_some()
    }

    pub(super) fn project_steps(&self, steps: &mut scarlett_runtime::turn::responses_tool_loop::Steps) {
        steps.prepend(self.completed_steps.clone());
    }

    pub(super) fn prior_steps(&self) -> Option<scarlett_runtime::turn::responses_tool_loop::Steps> {
        let mut prior = self.completed_steps.iter().cloned();
        Some(scarlett_runtime::turn::responses_tool_loop::Steps::new(prior.next()?, prior.collect()))
    }

    pub fn executed_result(
        &self,
        round: usize,
        id: &str,
        name: &str,
        arguments: &str,
    ) -> Option<Result<Value, String>> {
        self.recorded_call(round, id, name, arguments)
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

    async fn execution_token(&self) -> Option<String> {
        self.execution
            .lock()
            .await
            .clone()
            .or_else(|| self.previous.clone())
    }

    pub async fn release_checkpoint(&self) -> Result<(), sqlx::Error> {
        let Some(token) = self.execution_token().await else {
            return Ok(());
        };
        let run_id = self.input["runId"]
            .as_str()
            .ok_or_else(|| sqlx::Error::Protocol("Active approval claim has no run id".into()))?;
        release(&self.pool, run_id, &token, &self.tenant).await
    }

    pub async fn start_tool(&self) -> Result<(), sqlx::Error> {
        let Some(token) = self.previous.as_deref() else {
            return Ok(());
        };
        let mut execution = self.execution.lock().await;
        let run_id = self.input["runId"].as_str().unwrap_or_default();
        if let Some(active) = execution.as_deref() {
            return claims::renew_execution(&self.pool, run_id, active, &self.tenant).await;
        }
        *execution = Some(mark_execution_started(&self.pool, run_id, token, &self.tenant).await?);
        Ok(())
    }

    pub async fn persist_executed(
        &self,
        round: usize,
        id: &str,
        name: &str,
        arguments: &str,
        result: &Result<Value, String>,
    ) -> Result<(), sqlx::Error> {
        let args: Value = serde_json::from_str(arguments)
            .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
        let token = self.execution_token().await.ok_or_else(|| {
            sqlx::Error::Protocol("Approved tool result has no active claim".into())
        })?;
        let run_id = self.input["runId"].as_str().unwrap_or_default();
        let mut tx = self.pool.begin().await?;
        let mut state = sqlx::query_scalar::<_, sqlx::types::Json<Cursor>>(
            r#"SELECT snapshot FROM public.scarlett_workflow_snapshot
               WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3
                 AND snapshot->>'status'='resuming'
                 AND snapshot->>'orgId'=$4 AND snapshot->>'projectId'=$5 FOR UPDATE"#,
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .bind(&token)
        .bind(self.tenant.org_id())
        .bind(self.tenant.project_id().to_string())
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
                matches_arguments(call, id, name, &args)
                    && (call["approved"] == true || call["requiresApproval"] == false)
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
        let snapshot = state.snapshot_in(&self.tenant)?;
        let changed = sqlx::query(
            r#"UPDATE public.scarlett_workflow_snapshot SET snapshot=(snapshot || $3::jsonb) - 'executionStarted',"updatedAt"=now(),"updatedAtZ"=now()
               WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$4
                 AND snapshot->>'status'='resuming' AND snapshot->>'executionOwner'=$4
                 AND snapshot->>'executionStarted'='true'
                 AND snapshot->>'orgId'=$5 AND snapshot->>'projectId'=$6"#,
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .bind(sqlx::types::Json(snapshot))
        .bind(&token)
        .bind(self.tenant.org_id())
        .bind(self.tenant.project_id().to_string())
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(sqlx::Error::Protocol(
                "Approval execution checkpoint changed before result persistence".into(),
            ));
        }
        tx.commit().await
    }

    pub fn decision(&self, round: usize, id: &str, name: &str, arguments: &str) -> Decision<'_> {
        if let Some(call) = self.recorded_call(round, id, name, arguments) {
            return if call["approved"] != false {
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
        completed: Vec<Step>,
        headers: &HeaderMap,
        funding_round: u32,
        delivered: Vec<super::super::agent_subscribe::FollowUp>,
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
            .save(round, step.request_body, step.response, calls, None, completed, funding_round, delivered)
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
        completed: Vec<Step>,
        funding_round: u32,
        delivered: Vec<super::super::agent_subscribe::FollowUp>,
    ) -> Result<Cursor, sqlx::Error> {
        for call in &mut calls {
            call["requiresApproval"] =
                json!(self.protected.iter().any(|name| call["toolName"] == *name));
            if round == self.round
                && let Some(decision) = self.decisions.iter().find(|decision| same_call(decision, call))
            {
                if decision["approved"].is_boolean() {
                    call["approved"] = decision["approved"].clone();
                    call["reason"] = decision["reason"].clone();
                }
                if let Some(result) = decision.get("executionResult") {
                    call["executionResult"] = result.clone();
                }
                if let Some(binding) = decision.get("approvalBinding") {
                    call["approvalBinding"] = binding.clone();
                }
            }
            if call["requiresApproval"] == true && call["approvalBinding"].is_null() {
                bind_call(call, round, uuid::Uuid::new_v4().to_string());
            }
        }
        let mut completed_steps = self.completed_steps.clone();
        completed_steps.extend(completed);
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
            completed_steps,
            funding_round: Some(funding_round),
            delivered,
        };
        let previous = self.execution_token().await;
        state
            .persist(&self.pool, previous.as_deref(), &self.tenant)
            .await?;
        Ok(state)
    }
}

fn matches_arguments(call: &Value, id: &str, name: &str, args: &Value) -> bool {
    call["toolCallId"] == id && call["toolName"] == name && call["args"].eq(args)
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

    fn snapshot_in(
        &self,
        tenant: &scarlett_runtime::pg::memory_api::MemoryScope,
    ) -> Result<Value, sqlx::Error> {
        let mut snapshot = self.snapshot()?;
        snapshot["orgId"] = json!(tenant.org_id());
        snapshot["projectId"] = json!(tenant.project_id().to_string());
        Ok(snapshot)
    }

    pub(super) async fn persist<'e>(
        &self,
        executor: impl sqlx::PgExecutor<'e>,
        previous: Option<&str>,
        tenant: &scarlett_runtime::pg::memory_api::MemoryScope,
    ) -> Result<(), sqlx::Error> {
        let snapshot = self.snapshot_in(tenant)?;
        let changed=sqlx::query(r#"INSERT INTO public.scarlett_workflow_snapshot AS existing (workflow_name,run_id,"resourceId",snapshot,"createdAt","updatedAt") VALUES ($1,$2,$3,$4,now(),now())
 ON CONFLICT(workflow_name,run_id) DO UPDATE SET snapshot=excluded.snapshot,"updatedAt"=now(),"updatedAtZ"=now() WHERE existing.snapshot->>'claim'=$5 AND existing.snapshot->>'status'='resuming' AND existing.snapshot->>'orgId'=$6 AND existing.snapshot->>'projectId'=$7"#)
 .bind(WORKFLOW).bind(&self.run_id).bind(self.input.pointer("/memory/resource").and_then(Value::as_str)).bind(snapshot).bind(previous).bind(tenant.org_id()).bind(tenant.project_id().to_string()).execute(executor).await?;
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

fn accepted(run_id: &str, input: &Value, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::OK,
        json!({"accepted":true,"runId":run_id,"toolCallId":input["toolCallId"]}),
        headers,
    )
}

pub(in crate::units) async fn decide_native(
    Extension(storage): Extension<super::ProjectReads>,
    Path(agent): Path<String>,
    judge: Option<Extension<super::super::stored_judge_runtime::StoredJudgeConfig>>,
    request: Request,
) -> Response {
    let Ok(auth) = super::resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    };
    let Some((_, action)) = super::parse_path(request.uri().path()) else {
        return super::plain_not_found(request.headers());
    };
    let acknowledge = action == "send-tool-approval";
    let resume = matches!(action, "resume-stream" | "resume-stream-until-idle");
    let recover = action == "recover";
    let stream = (!acknowledge && !recover).then_some(!action.ends_with("-generate"));
    let fixed = match action {
        "approve-tool-call" | "approve-tool-call-generate" => Some(true),
        "decline-tool-call" | "decline-tool-call-generate" => Some(false),
        _ if acknowledge || resume || recover => None,
        _ => return super::plain_not_found(request.headers()),
    };
    let (parts, body) = request.into_parts();
    let Some(scope) = parts
        .extensions
        .get::<super::super::contract::ProjectScope>()
        .cloned()
        .map(|scope| {
            scarlett_runtime::pg::memory_api::MemoryScope::new(scope.org_id(), scope.project_id())
        })
    else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Session not found"}),
            &parts.headers,
        );
    };
    let Ok(bytes) = axum::body::to_bytes(body, 4_718_592).await else {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            &parts.headers,
        );
    };
    if bytes.is_empty() {
        return super::super::agents::root_not_expected(
            "undefined",
            &parts.headers,
        );
    }
    let mut input = match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(input)) => Value::Object(input),
        Ok(value) => {
            return super::super::agents::root_not_object(
                &value,
                &parts.headers,
            );
        }
        Err(error) => {
            return super::super::agents::malformed_json(
                &bytes,
                &error,
                &parts.headers,
            );
        }
    };
    if resume && !input["resumeData"]["toolCallId"].is_null() && input.get("toolCallId").is_none() {
        input["toolCallId"] = input["resumeData"]["toolCallId"].take();
    }
    if resume && input.get("approvalBinding").is_none() && !input["resumeData"]["approvalBinding"].is_null() {
        input["approvalBinding"] = input["resumeData"]["approvalBinding"].take();
    }
    if recover {
        input = json!({"runId":input["runId"].take()});
    }
    let decision = if resume {
        input.pointer("/resumeData/approved").or_else(|| input.get("approved"))
    } else {
        input.get("approved")
    };
    let approved = fixed.or_else(|| decision.and_then(Value::as_bool));
    let required: &[&str] = if acknowledge {
        &["resourceId", "threadId", "toolCallId"]
    } else if resume || recover {
        &["runId"]
    } else {
        &["runId", "toolCallId"]
    };
    let mut issues: Vec<Value> = ["runId", "toolCallId", "resourceId", "threadId"]
        .into_iter()
        .filter(|field| required.contains(field) || input.get(*field).is_some())
        .filter_map(|field| super::super::agents::string_schema_issue(field, input.get(field)))
        .collect();
    if (acknowledge || (resume && decision.is_some())) && approved.is_none() {
        issues.push(json!({"field":"approved","message":"Expected a boolean"}));
    }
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
        ("threadId", "Thread id is required"),
        ("resourceId", "Resource id is required"),
    ] {
        if input[field].as_str().is_some_and(|id| id.trim().is_empty() || id.contains('\0')) {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":message}),
                &parts.headers,
            );
        }
    }
    if let (Some(run), Some(call), Some(verdict), Some(stored_scope)) = (
        input["runId"].as_str(), input["toolCallId"].as_str(), approved,
        crate::units::contract::agent_api::stored_scope::StoredScope::of(&parts.extensions),
    ) && run.starts_with("direct-tool-") && (fixed.is_some() || acknowledge) {
        return match crate::units::agents::tool_direct_store::decide(
            &storage.pool, stored_scope, &agent, run, call, verdict,
        ).await {
            Ok(true) => accepted(run, &input, &parts.headers),
            Ok(false) => native_json(StatusCode::NOT_FOUND, json!({"error":"No pending tool approval"}), &parts.headers),
            Err(error) => storage_error(error, &parts.headers),
        };
    }
    if approved.is_some() && !input["approvalBinding"].is_object() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"approvalBinding is required; copy it from the pending tool call"}),
            &parts.headers,
        );
    }
    let headers = parts.headers.clone();
    let pending = Arc::new(std::sync::Mutex::new(None));
    let pending_task = Arc::clone(&pending);
    let execution = scarlett_runtime::background::spawn(async move {
        match claim_for(
            &storage.pool,
            &auth.user_id,
            &agent,
            &input,
            approved,
            Some((stream, &storage, &parts.headers)),
            &scope,
        )
        .await
        {
            Ok((state, Some(guard))) => {
                let started = Arc::new(AtomicBool::new(false));
                let pool = storage.pool.clone();
                let headers = parts.headers.clone();
                let run_id = state.run_id.clone();
                let claim = state.claim.clone();
                if let Ok(mut slot) = pending_task.lock() {
                    *slot = Some(PendingRestore {
                        pool: pool.clone(),
                        run_id: run_id.clone(),
                        claim: claim.clone(),
                        tenant: scope.clone(),
                        started: Arc::clone(&started),
                    });
                }
                let response = super::dispatch(
                    storage,
                    judge,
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
                        restore_before_execution(&pool, &run_id, claim.as_deref(), &scope).await
                {
                    return storage_error(error, &headers);
                }
                if acknowledge && response.status().is_success() && started.load(Ordering::Acquire) {
                    return accepted(&run_id, &input, &headers);
                }
                response
            }
            Ok((state, None)) if acknowledge => accepted(&state.run_id, &input, &parts.headers),
            Ok((state, None)) if state.stream => {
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
            Err(ClaimError::ResumeUncertain) => native_json(
                StatusCode::CONFLICT,
                json!({"error":RESUME_UNCERTAIN}),
                &parts.headers,
            ),
            Err(ClaimError::Conflict) => native_json(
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
            let pending = pending.lock().ok().and_then(|mut slot| slot.take());
            if let Some(pending) = pending
                && !pending.started.load(Ordering::Acquire)
                && let Err(restore) = restore_before_execution(
                    &pending.pool,
                    &pending.run_id,
                    pending.claim.as_deref(),
                    &pending.tenant,
                )
                .await
            {
                tracing::error!(%restore, "Could not restore interrupted approval claim");
            }
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Agent approval execution failed"}),
                &headers,
            )
        }
    }
}
