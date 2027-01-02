use crate::turn::thread_history::{
    WIRE_TOOL_RESULT_MAX_BYTES, truncate_head_tail, truncate_wire_tool_result,
};

use super::*;

pub(super) fn canonicalize_wire_tool_args(raw: &str, fallback: &Value) -> String {
    match serde_json::from_str::<Value>(raw) {
        Ok(parsed) => parsed.to_string(),
        // Providers reject a history that contains malformed arguments.
        Err(_) => fallback.to_string(),
    }
}

const DENIED_TOOL_REASON: &str = "tool denied";

fn denied_decision(reason: &str) -> ApprovalDecision {
    ApprovalDecision::Denied {
        reason: reason.to_owned(),
    }
}

struct CallOutcome {
    interactive: Option<Value>,
    decision: Result<ApprovalDecision, FactoryError>,
}

struct PreparedCall {
    permission: ToolPermission,
    denied_reason: Option<&'static str>,
    restored_decision: Option<ApprovalDecision>,
    interactive: Option<Value>,
}

enum ResolvedCall {
    Result(Value, bool),
    Detached,
}

impl AsyncTurn<'_, '_, '_> {
    pub(super) async fn tool_batch(
        &mut self,
        chat: &mut Vec<Value>,
        remaining: &RequestBudget,
        mut batch: ToolBatch,
        mut resumed: Option<(WaitKind, WaitAnswer)>,
    ) -> Result<RoundControl<ControllerEnd>, ControllerRoundError> {
        while let Some((mut call, args)) = batch.remaining_calls.pop_front() {
            let call_index = batch.index;
            let repeated_call = !self.call_ids.insert(call.id.clone());
            let prepared = self
                .prepare_call(
                    chat,
                    remaining,
                    &batch,
                    &call,
                    &args,
                    repeated_call,
                    &mut resumed,
                )
                .await?;
            let outcome = self
                .decide_call(chat, remaining, &batch, &call, &args, prepared)
                .await?;
            if let Some(exit) = self.cancel_before_result(&mut batch).await? {
                return Ok(exit);
            }
            let (result, is_denied) = match self
                .resolve_result(outcome, chat, &mut batch, &call, &args, remaining)
                .await?
            {
                ResolvedCall::Result(result, is_denied) => (result, is_denied),
                ResolvedCall::Detached => {
                    return Ok(RoundControl::Break(ControllerEnd::Detached));
                }
            };
            if let Some(exit) = self
                .publish_result(&mut batch, &mut call, &args, call_index, result, is_denied)
                .await?
            {
                return Ok(exit);
            }
            batch.index += 1;
        }
        self.finish_batch(chat, batch).await
    }

    async fn prepare_call(
        &mut self,
        chat: &[Value],
        remaining: &RequestBudget,
        batch: &ToolBatch,
        call: &CallAcc,
        args: &Value,
        repeated_call: bool,
        resumed: &mut Option<(WaitKind, WaitAnswer)>,
    ) -> Result<PreparedCall, ControllerRoundError> {
        let role_denied = self
            .permitted_tools
            .as_ref()
            .is_some_and(|allowed| !allowed.contains(&call.name));
        let permission = if role_denied {
            ToolPermission::Deny
        } else {
            self.deps.tools.tool_permission(&call.name).await
        };
        let mut denied_reason = if role_denied {
            Some("tool is not permitted for this role")
        } else {
            permission.blocked_reason()
        };
        self.emit(json!({"type":"tool_start","threadId":self.config.thread_id,"toolCallId":call.id,"toolName":call.name,"args":args})).await.map_err(ControllerRoundError::Direct)?;
        let restored = resumed.take();
        let (restored_decision, interactive) = if let Some((kind, answer)) = restored {
            self.restore_call(call, kind, answer, denied_reason).await?
        } else {
            let interactive = self
                .fresh_interactive(
                    chat,
                    remaining,
                    batch,
                    call,
                    args,
                    repeated_call,
                    &mut denied_reason,
                )
                .await?;
            (None, interactive)
        };
        Ok(PreparedCall {
            permission,
            denied_reason,
            restored_decision,
            interactive,
        })
    }

    async fn restore_call(
        &mut self,
        call: &CallAcc,
        kind: WaitKind,
        answer: WaitAnswer,
        denied_reason: Option<&'static str>,
    ) -> Result<(Option<ApprovalDecision>, Option<Value>), ControllerRoundError> {
        match (kind, answer) {
            (WaitKind::Approval, WaitAnswer::Denied(reason)) => {
                Ok((Some(ApprovalDecision::Denied { reason }), None))
            }
            (WaitKind::Approval, WaitAnswer::Approved | WaitAnswer::AlwaysApproved) => {
                let decision = match denied_reason {
                    Some(reason) => denied_decision(reason),
                    None => ApprovalDecision::Approved,
                };
                Ok((Some(decision), None))
            }
            (WaitKind::Interactive(payload) | WaitKind::InteractiveSchema { payload, .. }, WaitAnswer::Interactive(answer))
                if denied_reason.is_none() && !self.cancelled() =>
            {
                self.begin_effect().await?;
                let value = self
                    .deps
                    .tools
                    .resume_interactive(&call.name, payload, answer)
                    .await
                    .map_err(|error| ControllerRoundError::Persist(StepFailure::tool(error)))?;
                Ok((None, Some(value)))
            }
            (WaitKind::Interactive(_) | WaitKind::InteractiveSchema { .. }, WaitAnswer::Interactive(_)) => Ok((None, None)),
            _ => Err(ControllerRoundError::Direct(FactoryError::new(
                "controller answer does not match checkpoint",
            ))),
        }
    }

    async fn fresh_interactive(
        &mut self,
        chat: &[Value],
        remaining: &RequestBudget,
        batch: &ToolBatch,
        call: &CallAcc,
        args: &Value,
        repeated_call: bool,
        denied_reason: &mut Option<&'static str>,
    ) -> Result<Option<Value>, ControllerRoundError> {
        if denied_reason.is_some() || self.cancelled() {
            return Ok(None);
        }
        if let Err(error) = serde_json::from_str::<serde::de::IgnoredAny>(&call.args) {
            return Ok(Some(json!({"isError":true,"content":format!(
                "The arguments for {} are not valid JSON: {error}. Call the tool again with a JSON object.",
                call.name
            )})));
        }
        match self.deps.tools.interactive(&call.name, args).await {
            Some(InteractiveTool::Result(value)) => Ok(Some(value)),
            Some(InteractiveTool::Suspend(_)) if repeated_call => Ok(Some(
                json!({"isError":true,"content":"This suspension tool call ID was already used in this run."}),
            )),
            Some(InteractiveTool::Suspend(payload)) => {
                self.suspend_interactive(chat, remaining, batch, call, args, payload, denied_reason)
                    .await
            }
            None => Ok(None),
        }
    }

    async fn suspend_interactive(
        &mut self,
        chat: &[Value],
        remaining: &RequestBudget,
        batch: &ToolBatch,
        call: &CallAcc,
        args: &Value,
        payload: Value,
        denied_reason: &mut Option<&'static str>,
    ) -> Result<Option<Value>, ControllerRoundError> {
        let schema = self.config.tools.iter().find(|tool| {
            tool["name"].as_str() == Some(call.name.as_str()) || tool["function"]["name"].as_str() == Some(call.name.as_str())
        }).and_then(|tool| tool.get("resumeSchema")).cloned();
        if self.deps.approval.durable() {
            let kind = match &schema {
                Some(schema) => WaitKind::InteractiveSchema { payload: payload.clone(), schema: schema.clone() },
                None => WaitKind::Interactive(payload.clone()),
            };
            self.checkpoint(
                chat,
                remaining,
                batch,
                call,
                args,
                kind,
            )
            .await?;
        }
        let run = self
            .deps
            .approval
            .arm_interactive_schema(&call.id, &call.name, schema.as_ref())
            .map_err(|error| ControllerRoundError::Persist(StepFailure::approval(error)))?;
        if !self.cancelled() {
            self.emit(json!({
                "type":"tool_suspended", "threadId":self.config.thread_id,
                "runId":run, "toolCallId":call.id, "toolName":call.name,
                "args":args, "suspendPayload":payload,
            }))
            .await
            .map_err(ControllerRoundError::Direct)?;
        }
        let answer = self
            .deps
            .approval
            .await_interactive(&call.id)
            .await
            .map_err(|error| ControllerRoundError::Persist(StepFailure::approval(error)))?;
        let Some(answer) = answer.filter(|_| !self.cancelled()) else {
            return Ok(None);
        };
        if let Some(reason) = self
            .deps
            .tools
            .tool_permission(&call.name)
            .await
            .blocked_reason()
        {
            *denied_reason = Some(reason);
            return Ok(None);
        }
        if self.cancelled() {
            return Ok(None);
        }
        self.begin_effect().await?;
        let value = self
            .deps
            .tools
            .resume_interactive(&call.name, payload, answer)
            .await
            .map_err(|error| ControllerRoundError::Persist(StepFailure::tool(error)))?;
        Ok(Some(value))
    }

    async fn decide_call(
        &mut self,
        chat: &[Value],
        remaining: &RequestBudget,
        batch: &ToolBatch,
        call: &CallAcc,
        args: &Value,
        prepared: PreparedCall,
    ) -> Result<CallOutcome, ControllerRoundError> {
        let decision = if let Some(decision) = prepared.restored_decision {
            Ok(decision)
        } else if prepared.interactive.is_some() || self.cancelled() {
            Ok(ApprovalDecision::Approved)
        } else if let Some(reason) = prepared.denied_reason {
            Ok(denied_decision(reason))
        } else if prepared.permission == ToolPermission::Allow
            || (prepared.permission == ToolPermission::Default
                && self.config.yolo
                && call.name != "factory_publish")
        {
            Ok(ApprovalDecision::Approved)
        } else {
            self.request_approval(chat, remaining, batch, call, args)
                .await?
        };
        Ok(CallOutcome {
            interactive: prepared.interactive,
            decision,
        })
    }

    async fn request_approval(
        &mut self,
        chat: &[Value],
        remaining: &RequestBudget,
        batch: &ToolBatch,
        call: &CallAcc,
        args: &Value,
    ) -> Result<Result<ApprovalDecision, FactoryError>, ControllerRoundError> {
        self.checkpoint(chat, remaining, batch, call, args, WaitKind::Approval)
            .await?;
        self.deps
            .approval
            .arm(&call.id, &call.name, args)
            .await
            .map_err(|error| ControllerRoundError::Persist(StepFailure::approval(error)))?;
        self.emit(json!({"type":"tool_approval_required","threadId":self.config.thread_id,"toolCallId":call.id,"toolName":call.name,"args":args})).await.map_err(ControllerRoundError::Direct)?;
        let decision = match self.deps.approval.decide(&call.id, &call.name, args).await {
            Ok(ApprovalDecision::Approved) if !self.cancelled() => {
                self.recheck_permission(&call.name).await
            }
            decision => decision,
        };
        Ok(decision)
    }

    async fn recheck_permission(&mut self, name: &str) -> Result<ApprovalDecision, FactoryError> {
        if let Some(reason) = self.deps.tools.tool_permission(name).await.blocked_reason() {
            return Ok(denied_decision(reason));
        }
        Ok(ApprovalDecision::Approved)
    }

    async fn cancel_before_result(
        &mut self,
        batch: &mut ToolBatch,
    ) -> Result<Option<RoundControl<ControllerEnd>>, ControllerRoundError> {
        if !self.cancelled() {
            return Ok(None);
        }
        let mut parts = match self.open.take() {
            Some(open) => open.parts,
            None => Vec::new(),
        };
        parts.append(&mut batch.stored);
        if !parts.is_empty() {
            self.push_stored_assistant(batch, parts);
        }
        if let Some(id) = self.live.take() {
            let event = self.end_assistant_message(&id);
            self.emit(event)
                .await
                .map_err(ControllerRoundError::Direct)?;
        }
        Ok(Some(RoundControl::Break(ControllerEnd::Finish("aborted"))))
    }

    fn push_stored_assistant(&mut self, batch: &ToolBatch, parts: Vec<Value>) {
        self.rows.push(stored_assistant(
            &batch.mid,
            &self.config.thread_id,
            &self.config.resource_id,
            &batch.now,
            parts,
            (!batch.response.is_empty()).then_some(batch.response.as_str()),
            Some(assistant_metadata(
                &self.config.model,
                &self.config.provider,
            )),
        ));
    }

    async fn resolve_result(
        &mut self,
        outcome: CallOutcome,
        chat: &[Value],
        batch: &mut ToolBatch,
        call: &CallAcc,
        args: &Value,
        remaining: &RequestBudget,
    ) -> Result<ResolvedCall, ControllerRoundError> {
        if let Some(value) = outcome.interactive {
            return Ok(ResolvedCall::Result(value, false));
        }
        let decision = outcome
            .decision
            .map_err(|error| ControllerRoundError::Persist(StepFailure::approval(error)))?;
        match decision {
            ApprovalDecision::Denied { reason } => {
                Ok(ResolvedCall::Result(Value::String(reason), true))
            }
            ApprovalDecision::Detached => Ok(ResolvedCall::Detached),
            ApprovalDecision::Approved => {
                self.begin_effect().await?;
                match self.run_tool(batch, call, args, remaining).await? {
                    InteractiveTool::Result(result) => Ok(ResolvedCall::Result(result, false)),
                    InteractiveTool::Suspend(payload) => {
                        let mut denied_reason = None;
                        let result = self.suspend_interactive(chat, remaining, batch, call, args, payload, &mut denied_reason).await?;
                        match (result, denied_reason) {
                            (Some(value), _) => Ok(ResolvedCall::Result(value, false)),
                            (None, Some(reason)) => Ok(ResolvedCall::Result(Value::String(reason.to_owned()), true)),
                            (None, None) => Ok(ResolvedCall::Detached),
                        }
                    }
                }
            }
        }
    }

    async fn run_tool(
        &mut self,
        batch: &mut ToolBatch,
        call: &CallAcc,
        args: &Value,
        remaining: &RequestBudget,
    ) -> Result<InteractiveTool, ControllerRoundError> {
        let workspace = self.deps.tools.invocation_workspace().cloned();
        match self
            .deps
            .tools
            .execute_with_context(&call.name, args, remaining.remaining_rounds, ToolInvocationContext { workspace: workspace.as_ref() })
            .await
        {
            Ok(result) => Ok(result),
            Err(error) => {
                tracing::warn!(tool = %call.name, %error, "a failed tool ended the turn");
                let mut prefix = match self.open.take() {
                    Some(open) => open.parts,
                    None => Vec::new(),
                };
                prefix.extend(std::mem::take(&mut batch.stored));
                if !prefix.is_empty() {
                    self.push_stored_assistant(batch, prefix);
                }
                Err(ControllerRoundError::Persist(StepFailure::tool(error)))
            }
        }
    }

    async fn publish_result(
        &mut self,
        batch: &mut ToolBatch,
        call: &mut CallAcc,
        args: &Value,
        call_index: usize,
        result: Value,
        is_denied: bool,
    ) -> Result<Option<RoundControl<ControllerEnd>>, ControllerRoundError> {
        let denied_text = match result.as_str() {
            Some(text) => text,
            None => DENIED_TOOL_REASON,
        };
        let part = if is_denied {
            denied_call_part(&call.id, &call.name, args, denied_text)
        } else {
            result_part(&call.id, &call.name, args, &result)
        };
        self.emit(json!({"type":"message_update","id":batch.mid,"event":{"type":"part","index":batch.base+call_index,"part":part}})).await.map_err(ControllerRoundError::Direct)?;
        let is_error = match result.get("isError") {
            Some(Value::Bool(flag)) => *flag,
            _ => false,
        };
        if is_denied {
            self.emit(json!({"type":"tool_end","threadId":self.config.thread_id,"toolCallId":call.id,"result":result,"isError":is_error,"denied":true})).await.map_err(ControllerRoundError::Direct)?;
        } else {
            self.emit(json!({"type":"tool_end","threadId":self.config.thread_id,"toolCallId":call.id,"result":result,"isError":is_error})).await.map_err(ControllerRoundError::Direct)?;
        }
        if is_denied {
            batch.stored.push(denied_tool_part(
                &call.id,
                &call.name,
                args,
                denied_text,
                &batch.now,
            ));
        } else {
            batch.stored.push(stored_tool_part(
                &call.id,
                &call.name,
                args,
                &result,
                &batch.now,
                !self.config.yolo,
            ));
        }
        let wire_result = if is_denied {
            truncate_head_tail(denied_text, WIRE_TOOL_RESULT_MAX_BYTES)
        } else {
            truncate_wire_tool_result(&result, WIRE_TOOL_RESULT_MAX_BYTES)
        };
        batch
            .tool_rows
            .push(json!({"role":"tool","tool_call_id":call.id,"content":wire_result}));
        call.args = canonicalize_wire_tool_args(&call.args, args);
        batch.wire.push(json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.args}}));
        self.cancel_after_result(batch).await
    }

    async fn cancel_after_result(
        &mut self,
        batch: &mut ToolBatch,
    ) -> Result<Option<RoundControl<ControllerEnd>>, ControllerRoundError> {
        if !self.cancelled() {
            return Ok(None);
        }
        let mut parts = match self.open.take() {
            Some(open) => open.parts,
            None => Vec::new(),
        };
        parts.extend(std::mem::take(&mut batch.stored));
        self.push_stored_assistant(batch, parts);
        let event = self.end_assistant_message(&batch.mid);
        self.emit(event)
            .await
            .map_err(ControllerRoundError::Direct)?;
        self.live = None;
        Ok(Some(RoundControl::Break(ControllerEnd::Finish("aborted"))))
    }

    async fn finish_batch(
        &mut self,
        chat: &mut Vec<Value>,
        mut batch: ToolBatch,
    ) -> Result<RoundControl<ControllerEnd>, ControllerRoundError> {
        if self.config.yolo {
            let mut parts = match self.open.take() {
                Some(open) => open.parts,
                None => Vec::new(),
            };
            parts.extend(std::mem::take(&mut batch.stored));
            self.open = Some(Open {
                mid: batch.mid.clone(),
                parts,
                live: batch.base + batch.call_count,
            });
        } else {
            let event = self.end_assistant_message(&batch.mid);
            self.emit(event)
                .await
                .map_err(ControllerRoundError::Direct)?;
            self.live = None;
            batch.stored.push(step_start_part(&batch.now));
            self.rows.push(stored_assistant(&batch.mid,&self.config.thread_id,&self.config.resource_id,&batch.now,batch.stored,(!batch.response.is_empty()).then_some(batch.response.as_str()),Some(json!({"modelId":self.config.model,"provider":self.config.provider,"scarlett":{"responseBoundary":true}}))));
        }
        chat.push(json!({"role":"assistant","content":(!batch.response.is_empty()).then_some(batch.response),"tool_calls":batch.wire}));
        chat.extend(batch.tool_rows);
        Ok(RoundControl::Continue)
    }

    async fn checkpoint(
        &mut self,
        chat: &[Value],
        remaining: &RequestBudget,
        batch: &ToolBatch,
        call: &CallAcc,
        args: &Value,
        kind: WaitKind,
    ) -> Result<(), ControllerRoundError> {
        if self.deps.approval.durable() {
            let mut batch = batch.clone();
            batch
                .remaining_calls
                .push_front((call.clone(), args.clone()));
            self.deps
                .approval
                .checkpoint(
                    &call.id,
                    &call.name,
                    args,
                    kind,
                    TurnCheckpoint {
                        config: self.config.clone(),
                        allowed_tools: self.permitted_tools.cloned(),
                        chat: chat.to_vec(),
                        remaining: *remaining,
                        rows: self.rows.clone(),
                        output_bytes: self.output_bytes,
                        open: self.open.clone(),
                        call_ids: self.call_ids.clone(),
                        batch,
                    },
                )
                .await
                .map_err(|error| {
                    ControllerRoundError::Persist(if self.cancelled() {
                        StepFailure::cancelled(error)
                    } else {
                        StepFailure::approval(error)
                    })
                })?;
        }
        Ok(())
    }

    async fn begin_effect(&mut self) -> Result<(), ControllerRoundError> {
        self.deps
            .approval
            .begin_effect()
            .await
            .map_err(ControllerRoundError::Direct)?;
        if self.cancelled() {
            return Err(ControllerRoundError::Persist(StepFailure::cancelled(
                FactoryError::new("controller turn cancelled"),
            )));
        }
        Ok(())
    }
}
