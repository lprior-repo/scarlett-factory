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
            let role_denied = self
                .permitted_tools
                .as_ref()
                .is_some_and(|allowed| !allowed.contains(&call.name));
            let permission = if role_denied {
                ToolPermission::Deny
            } else {
                self.deps.tools.tool_permission(&call.name).await
            };
            let denied_reason = if role_denied {
                Some("tool is not permitted for this role")
            } else {
                permission.blocked_reason()
            };
            let mut denied_reason = denied_reason;
            self.emit(json!({"type":"tool_start","threadId":self.config.thread_id,"toolCallId":call.id,"toolName":call.name,"args":args})).await.map_err(ControllerRoundError::Direct)?;
            let restored = resumed.take();
            let mut restored_decision = None;
            let interactive = if let Some((kind, answer)) = restored {
                match (kind, answer) {
                    (WaitKind::Approval, WaitAnswer::Denied(reason)) => {
                        restored_decision = Some(ApprovalDecision::Denied { reason });
                        None
                    }
                    (WaitKind::Approval, WaitAnswer::Approved | WaitAnswer::AlwaysApproved) => {
                        restored_decision = Some(match denied_reason {
                            Some(reason) => ApprovalDecision::Denied {
                                reason: reason.to_owned(),
                            },
                            None => ApprovalDecision::Approved,
                        });
                        None
                    }
                    (WaitKind::Interactive(payload), WaitAnswer::Interactive(answer))
                        if denied_reason.is_none() && !self.cancelled() =>
                    {
                        self.begin_effect().await?;
                        Some(
                            self.deps
                                .tools
                                .resume_interactive(&call.name, payload, answer)
                                .await
                                .map_err(|error| {
                                    ControllerRoundError::Persist(StepFailure::tool(error))
                                })?,
                        )
                    }
                    (WaitKind::Interactive(_), WaitAnswer::Interactive(_)) => None,
                    _ => {
                        return Err(ControllerRoundError::Direct(FactoryError::new(
                            "controller answer does not match checkpoint",
                        )));
                    }
                }
            } else if denied_reason.is_some() || self.cancelled() {
                None
            } else if let Err(error) = serde_json::from_str::<serde::de::IgnoredAny>(&call.args) {
                Some(json!({"isError":true,"content":format!(
                    "The arguments for {} are not valid JSON: {error}. Call the tool again with a JSON object.",
                    call.name
                )}))
            } else {
                match self.deps.tools.interactive(&call.name, &args).await {
                    Some(InteractiveTool::Result(value)) => Some(value),
                    Some(InteractiveTool::Suspend(_)) if repeated_call => Some(
                        json!({"isError":true,"content":"This suspension tool call ID was already used in this run."}),
                    ),
                    Some(InteractiveTool::Suspend(payload)) => {
                        if self.deps.approval.durable() {
                            self.checkpoint(
                                chat,
                                remaining,
                                &batch,
                                &call,
                                &args,
                                WaitKind::Interactive(payload.clone()),
                            )
                            .await?;
                        }
                        let run = self
                            .deps
                            .approval
                            .arm_interactive(&call.id, &call.name)
                            .map_err(|error| {
                                ControllerRoundError::Persist(StepFailure::approval(error))
                            })?;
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
                            .map_err(|error| {
                                ControllerRoundError::Persist(StepFailure::approval(error))
                            })?;
                        if let Some(answer) = answer.filter(|_| !self.cancelled()) {
                            if let Some(reason) = self
                                .deps
                                .tools
                                .tool_permission(&call.name)
                                .await
                                .blocked_reason()
                            {
                                denied_reason = Some(reason);
                                None
                            } else if !self.cancelled() {
                                self.begin_effect().await?;
                                Some(
                                    self.deps
                                        .tools
                                        .resume_interactive(&call.name, payload, answer)
                                        .await
                                        .map_err(|error| {
                                            ControllerRoundError::Persist(StepFailure::tool(error))
                                        })?,
                                )
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    }
                    None => None,
                }
            };
            let decision = if let Some(decision) = restored_decision {
                Ok(decision)
            } else if interactive.is_some() || self.cancelled() {
                Ok(ApprovalDecision::Approved)
            } else if let Some(reason) = denied_reason {
                Ok(ApprovalDecision::Denied {
                    reason: reason.to_owned(),
                })
            } else if permission == ToolPermission::Allow
                || (permission == ToolPermission::Default
                    && self.config.yolo
                    && call.name != "factory_publish")
            {
                Ok(ApprovalDecision::Approved)
            } else {
                self.checkpoint(chat, remaining, &batch, &call, &args, WaitKind::Approval)
                    .await?;
                self.deps
                    .approval
                    .arm(&call.id, &call.name, &args)
                    .await
                    .map_err(|error| ControllerRoundError::Persist(StepFailure::approval(error)))?;
                self.emit(json!({"type":"tool_approval_required","threadId":self.config.thread_id,"toolCallId":call.id,"toolName":call.name,"args":args})).await.map_err(ControllerRoundError::Direct)?;
                match self.deps.approval.decide(&call.id, &call.name, &args).await {
                    Ok(ApprovalDecision::Approved) if !self.cancelled() => {
                        if let Some(reason) = self
                            .deps
                            .tools
                            .tool_permission(&call.name)
                            .await
                            .blocked_reason()
                        {
                            Ok(ApprovalDecision::Denied {
                                reason: reason.to_owned(),
                            })
                        } else {
                            Ok(ApprovalDecision::Approved)
                        }
                    }
                    decision => decision,
                }
            };
            if self.cancelled() {
                let mut parts = self.open.take().map(|open| open.parts).unwrap_or_default();
                parts.append(&mut batch.stored);
                if !parts.is_empty() {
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
                if let Some(id) = self.live.take() {
                    let event = self.end_assistant_message(&id);
                    self.emit(event)
                        .await
                        .map_err(ControllerRoundError::Direct)?;
                }
                return Ok(RoundControl::Break(ControllerEnd::Finish("aborted")));
            }
            let (result, is_denied) = if let Some(value) = interactive {
                (value, false)
            } else {
                match decision
                    .map_err(|error| ControllerRoundError::Persist(StepFailure::approval(error)))?
                {
                    ApprovalDecision::Denied { reason } => (Value::String(reason), true),
                    ApprovalDecision::Detached => {
                        return Ok(RoundControl::Break(ControllerEnd::Detached));
                    }
                    ApprovalDecision::Approved => {
                        self.begin_effect().await?;
                        let result = match self
                            .deps
                            .tools
                            .run_in_round(&call.name, &args, remaining.remaining_rounds)
                            .await
                        {
                            Ok(result) => result,
                            Err(error) => {
                                tracing::warn!(tool = %call.name, %error, "a failed tool ended the turn");
                                let mut prefix =
                                    self.open.take().map(|open| open.parts).unwrap_or_default();
                                prefix.extend(std::mem::take(&mut batch.stored));
                                if !prefix.is_empty() {
                                    self.rows.push(stored_assistant(
                                        &batch.mid,
                                        &self.config.thread_id,
                                        &self.config.resource_id,
                                        &batch.now,
                                        prefix,
                                        (!batch.response.is_empty())
                                            .then_some(batch.response.as_str()),
                                        Some(assistant_metadata(
                                            &self.config.model,
                                            &self.config.provider,
                                        )),
                                    ));
                                }
                                return Err(ControllerRoundError::Persist(StepFailure::tool(
                                    error,
                                )));
                            }
                        };
                        (result, false)
                    }
                }
            };
            let part = if is_denied {
                denied_call_part(
                    &call.id,
                    &call.name,
                    &args,
                    result.as_str().unwrap_or("tool denied"),
                )
            } else {
                result_part(&call.id, &call.name, &args, &result)
            };
            self.emit(json!({"type":"message_update","id":batch.mid,"event":{"type":"part","index":batch.base+call_index,"part":part}})).await.map_err(ControllerRoundError::Direct)?;
            let mut tool_end = json!({"type":"tool_end","threadId":self.config.thread_id,"toolCallId":call.id,"result":result,"isError":result["isError"] == true});
            if is_denied {
                tool_end["denied"] = json!(true);
            }
            self.emit(tool_end)
                .await
                .map_err(ControllerRoundError::Direct)?;
            if is_denied {
                batch.stored.push(denied_tool_part(
                    &call.id,
                    &call.name,
                    &args,
                    result.as_str().unwrap_or("tool denied"),
                    &batch.now,
                ));
            } else {
                batch.stored.push(stored_tool_part(
                    &call.id,
                    &call.name,
                    &args,
                    &result,
                    &batch.now,
                    !self.config.yolo,
                ));
            }
            let wire_result = if is_denied {
                truncate_head_tail(
                    result.as_str().unwrap_or("tool denied"),
                    WIRE_TOOL_RESULT_MAX_BYTES,
                )
            } else {
                truncate_wire_tool_result(&result, WIRE_TOOL_RESULT_MAX_BYTES)
            };
            batch
                .tool_rows
                .push(json!({"role":"tool","tool_call_id":call.id,"content":wire_result}));
            call.args = canonicalize_wire_tool_args(&call.args, &args);
            batch.wire.push(json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.args}}));
            if self.cancelled() {
                let mut parts = self.open.take().map(|open| open.parts).unwrap_or_default();
                parts.extend(std::mem::take(&mut batch.stored));
                let row = stored_assistant(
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
                );
                self.rows.push(row);
                let event = self.end_assistant_message(&batch.mid);
                self.emit(event)
                    .await
                    .map_err(ControllerRoundError::Direct)?;
                self.live = None;
                return Ok(RoundControl::Break(ControllerEnd::Finish("aborted")));
            }
            batch.index += 1;
        }
        if self.config.yolo {
            let mut parts = self.open.take().map(|open| open.parts).unwrap_or_default();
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
