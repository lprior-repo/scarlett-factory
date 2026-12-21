use super::native_json;
use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use scarlett_runtime::turn::responses_tool_loop::{Decision, Step};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;

pub(in crate::units) const WORKFLOW: &str = "native-agent-generate-approval";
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

    pub(super) async fn persist(
        &self,
        pool: &PgPool,
        previous: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        let snapshot = self.snapshot()?;
        let changed=sqlx::query(r#"INSERT INTO public.scarlett_workflow_snapshot AS existing (workflow_name,run_id,"resourceId",snapshot,"createdAt","updatedAt") VALUES ($1,$2,$3,$4,now(),now())
 ON CONFLICT(workflow_name,run_id) DO UPDATE SET snapshot=excluded.snapshot,"updatedAt"=now(),"updatedAtZ"=now() WHERE existing.snapshot->>'claim'=$5 AND existing.snapshot->>'status'='resuming'"#)
 .bind(WORKFLOW).bind(&self.run_id).bind(self.input.pointer("/memory/resource").and_then(Value::as_str)).bind(snapshot).bind(previous).execute(pool).await?;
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
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

pub(in crate::units) enum Target {
    Thread,
    Generate,
    Stream,
    Network,
}

pub(in crate::units) async fn claim(
    pool: &PgPool,
    owner: &str,
    agent: &str,
    body: &Value,
    approved: bool,
    target: Target,
) -> Result<Cursor, ClaimError> {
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
    if matches!(target, Target::Thread) {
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
    let compatible = match target {
        Target::Thread => state.network.is_none(),
        Target::Generate => !state.stream && state.network.is_none(),
        Target::Stream => state.stream && state.network.is_none(),
        Target::Network => state.stream && state.network.is_some(),
    };
    if !rows.is_empty() || !compatible {
        return Err(ClaimError::Conflict);
    }
    match state.status.as_str() {
        "resuming" => return Err(ClaimError::Conflict),
        "retryable" => {
            if !matches!(target, Target::Generate) || state.stream || state.network.is_some() {
                return Err(ClaimError::Conflict);
            }
            let Some(id) = call_id else {
                return Err(ClaimError::Conflict);
            };
            if state.calls.iter().any(|call| {
                call["requiresApproval"] == true
                    && call["approved"] == true
                    && call.get("executionResult").is_none()
            }) {
                return Err(ClaimError::Conflict);
            }
            let Some(call) = state.calls.iter().find(|call| call["toolCallId"] == id) else {
                return Err(ClaimError::Conflict);
            };
            let same_reason = call["reason"]
                == body
                    .get("reason")
                    .or_else(|| body.pointer("/resumeData/reason"))
                    .cloned()
                    .unwrap_or_default();
            if call["requiresApproval"] != true
                || call["approved"].as_bool() != Some(approved)
                || (!approved && !same_reason)
            {
                return Err(ClaimError::Conflict);
            }
            let previous_claim = state.claim.clone().ok_or(ClaimError::Conflict)?;
            let next_claim = uuid::Uuid::new_v4().to_string();
            state.status = "resuming".into();
            state.claim = Some(next_claim);
            let snapshot = state.snapshot()?;
            let changed = sqlx::query(
                r#"UPDATE public.scarlett_workflow_snapshot SET snapshot=$3,"updatedAt"=now(),"updatedAtZ"=now()
                   WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$4
                     AND snapshot->>'status'='retryable'"#,
            )
            .bind(WORKFLOW)
            .bind(&state.run_id)
            .bind(sqlx::types::Json(snapshot))
            .bind(previous_claim)
            .execute(&mut *tx)
            .await?;
            if changed.rows_affected() != 1 {
                return Err(ClaimError::Conflict);
            }
            tx.commit().await?;
            return Ok(state);
        }
        "suspended" => {}
        _ => return Err(ClaimError::Conflict),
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
    if state.pending().next().is_none() {
        state.status = "resuming".into();
        state.claim = Some(uuid::Uuid::new_v4().to_string());
    }
    let snapshot = state.snapshot()?;
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot SET snapshot=$3,"updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'status'='suspended'"#,
    )
    .bind(WORKFLOW)
    .bind(&state.run_id)
    .bind(sqlx::types::Json(snapshot))
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(ClaimError::Conflict);
    }
    tx.commit().await?;
    Ok(state)
}

pub(in crate::units) async fn mark_retryable(
    pool: &PgPool,
    run_id: &str,
    token: &str,
) -> Result<(), sqlx::Error> {
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot
           SET snapshot=jsonb_set(snapshot,'{status}','"retryable"'::jsonb),
               "updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3
             AND snapshot->>'status'='resuming' AND snapshot->>'stream'='false'
             AND COALESCE(snapshot->'network','null'::jsonb)='null'::jsonb"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(token)
    .execute(pool)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(sqlx::Error::Protocol(
            "Failed approval checkpoint no longer matches the active claim".into(),
        ));
    }
    Ok(())
}

pub(in crate::units) async fn release(
    pool: &PgPool,
    run_id: &str,
    token: &str,
) -> Result<(), sqlx::Error> {
    let changed = sqlx::query("DELETE FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3 AND snapshot->>'status'='resuming'").bind(WORKFLOW).bind(run_id).bind(token).execute(pool).await?;
    if changed.rows_affected() != 1 {
        return Err(sqlx::Error::Protocol(
            "Active approval checkpoint no longer matches the claim".into(),
        ));
    }
    Ok(())
}
