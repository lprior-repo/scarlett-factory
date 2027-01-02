use super::super::super::{
    agents::builder_name,
    scarlett_task_state::{Snapshot, to_llm_message},
    scarlett_task_store::answer_for_run,
    scarlett_task_tools::TaskTool,
};
use super::super::{task_events::Steps, task_wire};
use super::AgentProvider;
use super::{
    Completion, Projection, Relay, StreamFailure, StreamOutcome, StreamTurn, WireRequest, event,
};
use scarlett_runtime::turn::{
    FactoryError,
    responses_tool_loop::{Decision, MAX_STEPS, PendingCall, Resolution, Resolver, RoundError, ToolCall as ProjectedCall, ToolRun},
    responses_task_frames::{TaskFrame, TaskFrames},
    tool_call::ToolCall as NamedCall,
    turn_wire::WireKind,
};
use serde_json::{Value, json};

type ToolCall = NamedCall<&'static str>;

struct ToolInput {
    index: u64,
    id: String,
    name: &'static str,
    json: String,
}

pub(super) struct Turn {
    block: Option<ToolInput>,
    pub(super) tool_positions: Vec<usize>,
    active: Vec<&'static str>,
    frames: TaskFrames<&'static str>,
    pub(super) calls: Vec<ToolCall>,
    snapshot: Snapshot,
    pub(super) signal: Option<Value>,
    pub(super) steps: Steps,
    parts: Vec<Value>,
    remaining: u8,
    runner: Option<ToolRun>,
}

impl Turn {
    pub(super) fn clear_pending(&mut self) {
        self.calls.clear();
        self.tool_positions.clear();
        self.frames = TaskFrames::default();
    }

    pub(super) fn new(wire: &WireRequest, memory: Option<&StreamTurn>) -> Option<Box<Self>> {
        let active = wire.body["tools"]
            .as_array()?
            .iter()
            .map(|tool| {
                let name = tool["name"].as_str()?;
                if memory.is_some() {
                    task_wire::task_name(name)
                        .map(|tool| tool.as_str())
                        .or_else(|| crate::units::browser::tool_name(name))
                } else {
                    builder_name(name).or_else(|| crate::units::browser::tool_name(name))
                }
            })
            .collect::<Option<Vec<_>>>()?;
        if active.is_empty() {
            return None;
        }
        Some(Box::new(Self {
            active,
            block: None,
            tool_positions: Vec::new(),
            frames: TaskFrames::default(),
            calls: Vec::new(),
            snapshot: Snapshot::recall(memory.map_or(&[], StreamTurn::task_history)),
            signal: None,
            steps: Steps::new(memory.is_some()),
            parts: Vec::new(),
            remaining: MAX_STEPS as u8,
            runner: None,
        }))
    }
}

fn anthropic_frame<'a>(
    block: &'a mut Option<ToolInput>,
    active: &[&'static str],
    frame: &'a Value,
) -> Result<Option<TaskFrame<'a, &'static str>>, StreamFailure> {
    let invalid = StreamFailure::Invalid;
    let index = || frame["index"].as_u64().ok_or(invalid);
    let content = &frame["content_block"];
    match frame["type"].as_str() {
        Some("content_block_start") if content["type"] == "tool_use" => {
            let requested = content["name"].as_str().ok_or(invalid)?;
            let name = task_wire::task_name(requested)
                .map(|name| name.as_str())
                .or_else(|| builder_name(requested))
                .or_else(|| crate::units::browser::tool_name(requested))
                .filter(|name| active.contains(name))
                .ok_or(invalid)?;
            let id = content["id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or(invalid)?;
            if block.is_some() || content["input"].as_object().is_none_or(|o| !o.is_empty()) {
                return Err(invalid);
            }
            *block = Some(ToolInput {
                index: index()?,
                id: id.into(),
                name,
                json: String::new(),
            });
            Ok(Some(TaskFrame::InputStart { call_id: id, name }))
        }
        Some("content_block_delta") if frame["delta"]["type"] == "input_json_delta" => {
            let current = block.as_mut().ok_or(invalid)?;
            if current.index != index()? {
                return Err(invalid);
            }
            let delta = frame["delta"]["partial_json"].as_str().ok_or(invalid)?;
            current.json.push_str(delta);
            Ok(Some(TaskFrame::InputDelta {
                call_id: &current.id,
                name: current.name,
                delta,
            }))
        }
        Some("content_block_stop") if block.is_some() => {
            let current = block.take().ok_or(invalid)?;
            if current.index != index()? {
                return Err(invalid);
            }
            let args = if current.json.is_empty() {
                json!({})
            } else {
                serde_json::from_str(&current.json).map_err(|_| invalid)?
            };
            Ok(Some(TaskFrame::Call(ToolCall::new(
                current.id.clone(),
                current.name,
                current.id,
                args,
            ))))
        }
        Some("message_stop" | "content_block_start" | "content_block_delta" | "message_delta")
            if block.is_some() =>
        {
            Err(invalid)
        }
        _ => Ok(None),
    }
}

fn matches_output(calls: &[ToolCall], response: &Value) -> bool {
    if response["status"] != "completed" {
        return false;
    }
    let mut items = response["output"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["type"] == "function_call");
    calls.iter().all(|call| {
        items.next().is_some_and(|item| {
            item["status"] == "completed"
                && item["id"] == call.trigger()
                && item["call_id"] == call.call_id()
                && item["name"] == call.name()
                && item["arguments"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .as_ref()
                    == Some(call.args())
        })
    }) && items.next().is_none()
}

fn payload(call: &ToolCall, provider: WireKind) -> Value {
    let mut payload =
        json!({"toolCallId":call.call_id(),"toolName":call.name(),"args":call.args()});
    if matches!(provider, WireKind::OpenAi) {
        payload["providerMetadata"] = json!({"openai":{"itemId":call.trigger()}});
    }
    payload
}

enum TaskToolResult {
    Json(Value),
    ErrorText(String),
}

impl TaskToolResult {
    fn into_result(self) -> Result<Value, String> {
        match self {
            Self::Json(value) => Ok(value),
            Self::ErrorText(error) => Err(error),
        }
    }

    fn from_builder(value: Result<Value, String>) -> Self {
        match value {
            Ok(value) => Self::from_value(value),
            Err(message) => Self::ErrorText(message),
        }
    }

    fn from_value(value: Value) -> Self {
        let error = if value["isError"] == true {
            value["content"].as_str()
        } else if value["error"] == true {
            value["message"].as_str()
        } else {
            None
        };
        match error {
            Some(error) => Self::ErrorText(error.to_owned()),
            None if value["isError"] == true || value["error"] == true => {
                Self::ErrorText(value.to_string())
            }
            None => Self::Json(value),
        }
    }

    fn apply(self, invocation: &mut Value) {
        match self {
            Self::Json(value) => {
                invocation["result"] = value;
                invocation["state"] = json!("result");
            }
            Self::ErrorText(error) => {
                invocation["errorText"] = json!(error);
                invocation["state"] = json!("output-error");
            }
        }
    }
}

async fn resolve_task(
    memory: Option<&StreamTurn>,
    tool: TaskTool,
    args: &Value,
) -> Result<TaskToolResult, StreamFailure> {
    if let Some(error) = tool.validation_error(args) {
        return Ok(TaskToolResult::from_value(error));
    }
    if memory.is_some_and(|memory| memory.read_only()) && !matches!(tool, TaskTool::Check) {
        return Ok(TaskToolResult::ErrorText(
            "Task memory is read-only".to_owned(),
        ));
    }
    let result = match memory.and_then(|memory| memory.task_scope()) {
        Some((pool, scope, thread)) => {
            answer_for_run(pool, scope, thread, tool, args, memory.and_then(StreamTurn::tool_lease)).await
        }
        None => {
            serde_json::from_str(&tool.http_answer(args)).map_err(|_| StreamFailure::Invalid)?
        }
    };
    Ok(TaskToolResult::from_value(result))
}

struct StreamToolScope<'a> {
    memory: Option<&'a StreamTurn>,
    builder: Option<&'a super::super::BuilderStore>,
    gate: Option<&'a super::super::approval::Gate>,
}

impl Resolver for StreamToolScope<'_> {
    fn decision(&self, round: usize, id: &str, name: &str, arguments: &str) -> Decision<'_> {
        self.gate.map_or(Decision::Execute, |gate| gate.decision(round, id, name, arguments))
    }

    async fn resolve(&self, name: &str, arguments: &str) -> Resolution {
        if let Some(lease) = self.memory.and_then(StreamTurn::tool_lease) {
            lease.ensure_live().await.map_err(|_| FactoryError::new("Agent run lease lost"))?;
        }
        let args: Value = serde_json::from_str(arguments)
            .map_err(|_| FactoryError::new("Invalid stream tool arguments"))?;
        let result = if let Some(tool) = TaskTool::parse(name) {
            resolve_task(self.memory, tool, &args).await
                .map_err(|error| FactoryError::new(error.message()))?
                .into_result()
        } else {
            let builder = self.builder.ok_or_else(|| FactoryError::new("Stream tool store unavailable"))?;
            builder.call(name, &args).await
        };
        Ok(Some(result))
    }

    async fn resolve_for_call(&self, round: usize, id: &str, name: &str, arguments: &str) -> Resolution {
        let Some(gate) = self.gate else { return self.resolve(name, arguments).await };
        if let Some(result) = gate.executed_result(round, id, name, arguments) {
            return Ok(Some(result));
        }
        gate.start_tool().await.map_err(|error| FactoryError::database(&error))?;
        let result = self.resolve(name, arguments).await?;
        if let Some(result) = &result
            && gate.call_decision(round, id, name, arguments)
        {
            gate.persist_executed(round, id, name, arguments, result).await
                .map_err(|error| FactoryError::database(&error))?;
        }
        Ok(result)
    }
}

fn tool_invocation(call: ProjectedCall, provider: WireKind) -> Value {
    let args = serde_json::from_str::<Value>(&call.arguments).unwrap_or(Value::Null);
    let mut invocation = json!({"toolCallId":call.call_id,"toolName":call.name,"args":args});
    if matches!(provider, WireKind::OpenAi) {
        invocation["providerMetadata"] = json!({"openai":{"itemId":call.item_id}});
    }
    TaskToolResult::from_builder(call.result).apply(&mut invocation);
    invocation
}

fn emit(run_id: &str, out: &mut String, kind: &str, payload: &Value) {
    event(
        out,
        json!({"type":kind,"runId":run_id,"from":"AGENT","payload":payload}),
    );
}

impl Projection {
    pub(super) fn tool_frame(
        &mut self,
        frame: &Value,
        out: &mut String,
    ) -> Result<(), StreamFailure> {
        let Some(turn) = &mut self.tasks else {
            return Ok(());
        };
        let AgentProvider::Native(provider) = self.provider else {
            return Err(StreamFailure::Invalid);
        };
        let input = match provider {
            WireKind::OpenAi => turn
                .frames
                .observe(frame, &turn.active)
                .map_err(|_| StreamFailure::Invalid)?,
            WireKind::Anthropic => anthropic_frame(&mut turn.block, &turn.active, frame)?,
        };
        let Some(input) = input else {
            return Ok(());
        };
        let (kind, data) = match input {
            TaskFrame::InputStart { call_id, name } => (
                "tool-call-input-streaming-start",
                json!({"toolCallId":call_id,"toolName":name}),
            ),
            TaskFrame::InputDelta {
                call_id,
                name,
                delta,
            } => (
                "tool-call-delta",
                json!({"toolCallId":call_id,"toolName":name,"argsTextDelta":delta}),
            ),
            TaskFrame::InputEnd { call_id } => (
                "tool-call-input-streaming-end",
                json!({"toolCallId":call_id}),
            ),
            TaskFrame::Call(call) => {
                if turn.calls.iter().any(|c| c.call_id() == call.call_id()) {
                    return Err(StreamFailure::Invalid);
                }
                if matches!(provider, WireKind::Anthropic) {
                    emit(
                        &self.run_id,
                        out,
                        "tool-call-input-streaming-end",
                        &json!({"toolCallId":call.call_id()}),
                    );
                }
                let data = payload(&call, provider);
                turn.calls.push(call);
                ("tool-call", data)
            }
        };
        self.start(out);
        self.end_text(out);
        emit(&self.run_id, out, kind, &data);
        Ok(())
    }
}

impl Relay {
    pub(super) fn restore(
        &mut self,
        state: super::super::approval::Cursor,
    ) -> Result<Completion, StreamFailure> {
        let turn = self
            .projection
            .tasks
            .as_mut()
            .ok_or(StreamFailure::Invalid)?;
        if !(1..=MAX_STEPS).contains(&state.round) {
            return Err(StreamFailure::Invalid);
        }
        turn.remaining = u8::try_from(MAX_STEPS + 1 - state.round).map_err(|_| StreamFailure::Invalid)?;
        turn.tool_positions = state.positions;
        for mut call in state.calls {
            let name = turn
                .active
                .iter()
                .find(|name| call["toolName"] == **name)
                .copied()
                .ok_or(StreamFailure::Invalid)?;
            let id = call["toolCallId"]
                .as_str()
                .ok_or(StreamFailure::Invalid)?
                .to_owned();
            let trigger = call
                .pointer("/providerMetadata/openai/itemId")
                .and_then(Value::as_str)
                .unwrap_or(&id)
                .to_owned();
            turn.calls
                .push(ToolCall::new(id, name, trigger, call["args"].take()));
        }
        match self.projection.provider {
            AgentProvider::Native(WireKind::OpenAi) => Ok(Completion::Responses(state.response)),
            AgentProvider::Native(WireKind::Anthropic) => Ok(Completion::Messages {
                response: state.response,
                text: state.text,
            }),
            _ => Err(StreamFailure::Invalid),
        }
    }

    pub(super) async fn settle_task_runner(&mut self, completion: &Completion) -> Result<(), StreamFailure> {
        let Some(turn) = self.projection.tasks.as_mut() else { return Ok(()) };
        let Some(mut runner) = turn.runner.take() else { return Ok(()) };
        let StreamOutcome::Reply { response, text } = completion.outcome() else {
            return Err(StreamFailure::Invalid);
        };
        let round = MAX_STEPS + 1 - usize::from(turn.remaining);
        let scope = StreamToolScope { memory: self.memory.as_ref(), builder: self.builder.as_ref(), gate: self.approval.as_ref() };
        runner.finish(round, text, response, &scope).await.map_err(|_| StreamFailure::Invalid)
    }

    pub(super) async fn run_tasks(
        &mut self,
        completion: Completion,
        out: &mut String,
    ) -> Result<bool, StreamFailure> {
        let invalid = StreamFailure::Invalid;
        let (response, text) = match completion {
            Completion::Responses(response) => (response, String::new()),
            Completion::Messages { response, text } => (response, text),
            Completion::OlderMessages => return Err(invalid),
        };
        self.projection.end_text(out);
        let turn = self.projection.tasks.as_mut().ok_or(invalid)?;
        let positions = std::mem::take(&mut turn.tool_positions);
        let (lead, tail) = text
            .split_at_checked(positions.first().copied().unwrap_or(text.len()))
            .ok_or(invalid)?;
        let mut segments = Vec::new();
        if positions.len() > 1 {
            if positions.len() != turn.calls.len() {
                return Err(invalid);
            }
            let mut start = 0;
            for position in &positions {
                segments.push(text.get(start..*position).ok_or(invalid)?);
                start = *position;
            }
            segments.push(text.get(start..).ok_or(invalid)?);
        }
        let parts = task_wire::TaskText {
            lead,
            tail,
            segments: (!segments.is_empty()).then_some(segments.as_slice()),
        };
        let AgentProvider::Native(provider) = self.projection.provider else {
            return Err(invalid);
        };
        let valid = match provider {
            WireKind::OpenAi => matches_output(&turn.calls, &response),
            WireKind::Anthropic => response["stop_reason"] == "tool_use" && turn.block.is_none(),
        };
        if !valid {
            return Err(invalid);
        }
        let retry = self.retry.as_mut().ok_or(invalid)?;
        let round = MAX_STEPS + 1 - usize::from(turn.remaining);
        let key = match provider { WireKind::OpenAi => "input", WireKind::Anthropic => "messages" };
        if !retry.wire.body[key].is_array() {
            return Err(invalid);
        }
        if turn.runner.is_none() {
            let defs = retry.wire.body["tools"].as_array().ok_or(invalid)?;
            turn.runner = Some(ToolRun::new(&self.projection.ctx.model_id, self.projection.provider.name(),
                "Agent request", defs, &turn.active, round, true).map_err(|_| invalid)?);
        }
        let runner = turn.runner.as_mut().ok_or(invalid)?;
        let calls = turn.calls.iter().map(|call| PendingCall {
            item_id: call.trigger().to_owned(), call_id: call.call_id().to_owned(),
            name: call.name().to_owned(), arguments: call.args().to_string(),
        }).collect();
        let scope = StreamToolScope { memory: self.memory.as_ref(), builder: self.builder.as_ref(), gate: self.approval.as_ref() };
        let dispatched = match runner.round(round, calls, &text, &response, &scope).await {
            Ok(result) => result,
            Err(RoundError::Suspended) => {
                let gate = self.approval.as_ref().ok_or(invalid)?;
                let calls = turn.calls.iter().map(|call| payload(call, provider)).collect();
                let state = gate.save(round, retry.wire.body.take(), response, calls, Some((text, positions)), Vec::new(), retry.http.funded_round(), Vec::new())
                    .await.map_err(|error| {
                        tracing::warn!(%error, "Could not persist stream approval");
                        StreamFailure::Storage
                    })?;
                if let Some(hook) = &self.on_suspended {
                    (hook.0)(&self.projection.run_id, &state.output());
                }
                out.push_str(&state.stream_output());
                self.suspended = true;
                return Ok(false);
            }
            Err(RoundError::Resolve(error)) => {
                tracing::warn!(%error, "Agent stream tool could not settle");
                return Err(StreamFailure::Storage);
            }
            Err(RoundError::Invalid(_)) => return Err(invalid),
        };
        turn.calls.clear();
        let results: Vec<_> = dispatched.calls.into_iter().map(|call| {
            let invocation = tool_invocation(call, provider);
            emit(&self.projection.run_id, out, "tool-result", &invocation);
            invocation
        }).collect();
        turn.remaining -= 1;
        let more = dispatched.continued;
        let input = retry.wire.body[key].as_array_mut().ok_or(invalid)?;
        if more
            && let Some((_, _, thread)) = self.memory.as_ref().and_then(|memory| memory.task_scope())
            && let Some(result) = results
                .iter()
                .rev()
                .map(|r| &r["result"])
                .find(|r| r["tasks"].is_array() && r["isError"] == false)
        {
            turn.signal = turn.snapshot.update(thread, result);
        }
        let message = turn.signal.as_ref().map(to_llm_message);
        let text = message.as_ref().and_then(|m| m["content"].as_str());
        task_wire::continue_turn(provider, input, parts, &results, text);
        if let Some(memory) = &mut self.memory {
            memory.record_tools(parts, &results, turn.signal.as_ref());
        }
        let tool_message_id = self
            .memory
            .as_ref()
            .and_then(|memory| memory.tool_message_id())
            .map(str::to_owned);
        let mut step = turn.steps.record(
            provider,
            &self.projection.ctx,
            &response,
            parts,
            &results,
            text,
        );
        if let Some(message_id) = tool_message_id {
            step["messageId"] = json!(message_id);
        }
        let stopped = match &self.stop_when {
            Some(hook) => (hook.0)(turn.steps.snapshot()).await,
            None => false,
        };
        let more = more && !stopped;
        step["stepResult"]["isContinued"] = more.into();
        if more {
            super::prepend_boundary(&mut step, &self.projection.boundary);
            emit(&self.projection.run_id, out, "step-finish", &step);
            if let Some(status) = &mut self.projection.status
                && let Some(memory) = &mut self.memory
            {
                if let Some(segments) = parts.segments {
                    for (index, invocation) in results.into_iter().enumerate() {
                        if let Some(text) = segments.get(index).filter(|text| !text.is_empty()) {
                            turn.parts.push(json!({"type":"text","text":text}));
                        }
                        turn.parts
                            .push(json!({"type":"tool-invocation","toolInvocation":invocation}));
                    }
                    if let Some(text) = segments.last().filter(|text| !text.is_empty()) {
                        turn.parts.push(json!({"type":"text","text":text}));
                    }
                } else {
                    if !lead.is_empty() {
                        turn.parts.push(json!({"type":"text","text":lead}));
                    }
                    for invocation in results {
                        turn.parts
                            .push(json!({"type":"tool-invocation","toolInvocation":invocation}));
                    }
                    if !tail.is_empty() {
                        turn.parts.push(json!({"type":"text","text":tail}));
                    }
                }
                if let Some(observation) = memory.observation_mut() {
                    observation
                        .advance(status, &turn.parts)
                        .map_err(|_| StreamFailure::Storage)?;
                }
            }
            retry.http.advance_funded_call().map_err(|_| StreamFailure::Invalid)?;
            retry.pending = true;
            retry.remaining = 1;
            turn.frames = TaskFrames::default();
        } else {
            let saved = Self::persist(self.memory.as_ref(), StreamOutcome::Tools).await?;
            self.projection.finish_run(out, step, saved, if stopped { "stop_condition" } else { "max_steps" });
        }
        Ok(more)
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::approval::Cursor;
    use super::super::{RelayInput, start_relay};
    use super::*;
    use axum::http::HeaderMap;
    use scarlett_runtime::turn::rig_http::RigHttp;

    #[test]
    fn stateless_turns_accept_builder_tools_but_not_memory_tasks() {
        let mut wire = WireRequest {
            path: "/v1/responses".into(),
            headers: Default::default(),
            body: json!({"tools":[{"name":"list-available-agents"}]}),
        };
        assert!(Turn::new(&wire, None).is_some());
        wire.body["tools"] = json!([{"name":"save-workflow"}]);
        assert!(Turn::new(&wire, None).is_some());
        for name in ["task_write", "unknown"] {
            wire.body["tools"] = json!([{"name":"list-available-agents"},{"name":name}]);
            assert!(Turn::new(&wire, None).is_none());
        }
    }

    #[test]
    fn anthropic_requires_active_complete_tool_input() {
        let active = ["task_complete"];
        let start = json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_a","name":"task_complete","input":{}}});
        let delta = |index, text: &str| json!({"type":"content_block_delta","index":index,"delta":{"type":"input_json_delta","partial_json":text}});
        let stop = json!({"type":"content_block_stop","index":1});
        let mut block = None;
        assert!(anthropic_frame(&mut block, &[], &start).is_err());
        assert!(anthropic_frame(&mut block, &active, &delta(1, "{}")).is_err());
        assert!(matches!(
            anthropic_frame(&mut block, &active, &start),
            Ok(Some(TaskFrame::InputStart {
                call_id: "toolu_a",
                ..
            }))
        ));
        assert!(anthropic_frame(&mut block, &active, &delta(0, "{}")).is_err());
        assert!(anthropic_frame(&mut block, &active, &json!({"type":"message_stop"})).is_err());
        assert!(anthropic_frame(&mut block, &active, &delta(1, r#"{"id":"#)).is_ok());
        assert!(anthropic_frame(&mut block, &active, &stop).is_err());
        assert!(anthropic_frame(&mut block, &active, &start).is_ok());
        for fragment in [r#"{"id":"#, r#""a"}"#] {
            assert!(matches!(
                anthropic_frame(&mut block, &active, &delta(1, fragment)),
                Ok(Some(TaskFrame::InputDelta { .. }))
            ));
        }
        assert!(matches!(anthropic_frame(&mut block,&active,&stop),
            Ok(Some(TaskFrame::Call(call))) if call.call_id()=="toolu_a" && *call.args()==json!({"id":"a"})));
        assert!(block.is_none());
    }

    #[test]
    fn task_validation_errors_are_mapped_to_error_text() {
        let mut invocation = payload(
            &ToolCall::new(
                "call_invalid".into(),
                "task_write",
                "call_invalid".into(),
                json!({}),
            ),
            WireKind::Anthropic,
        );
        TaskToolResult::from_value(json!({
            "error":true,
            "message":"Tool input validation failed for task_write",
            "validationErrors":{"tasks":"Required"}
        }))
        .apply(&mut invocation);
        assert_eq!(invocation["state"], "output-error");
        assert_eq!(
            invocation["errorText"],
            "Tool input validation failed for task_write"
        );
    }

    #[test]
    fn missing_listing_result_is_a_tool_error_not_a_stream_failure() {
        let mut invocation = json!({
            "toolCallId":"call_missing",
            "toolName":"list-available-workflows",
            "args":{}
        });
        TaskToolResult::from_builder(Err("Listing snapshot is missing this tool".to_owned()))
            .apply(&mut invocation);
        assert_eq!(invocation["state"], "output-error");
        assert_eq!(
            invocation["errorText"],
            "Listing snapshot is missing this tool"
        );
    }

    #[test]
    fn task_storage_errors_are_mapped_to_error_text() {
        let mut invocation = payload(
            &ToolCall::new(
                "call_failed".into(),
                "task_check",
                "call_failed".into(),
                json!({}),
            ),
            WireKind::OpenAi,
        );
        TaskToolResult::from_value(json!({
            "content":"Failed to check tasks: database unavailable",
            "tasks":[],
            "summary":{"total":0},
            "isError":true
        }))
        .apply(&mut invocation);
        assert_eq!(invocation["state"], "output-error");
        assert_eq!(
            invocation["errorText"],
            "Failed to check tasks: database unavailable"
        );
    }

    #[test]
    fn execute_only_the_confirmed_call_set() {
        let calls = [ToolCall::new(
            "c".into(),
            "task_complete",
            "item".into(),
            json!({"id":"a"}),
        )];
        let mut response = json!({"status":"completed","output":[{"id":"item","status":"completed","type":"function_call","call_id":"c","name":"task_complete","arguments":r#"{"id":"a"}"#}]});
        assert!(matches_output(&calls, &response));
        assert!(!matches_output(&[], &response));
        response["status"] = json!("incomplete");
        assert!(!matches_output(&calls, &response));
        response["status"] = json!("completed");
        response["output"][0]["arguments"] = json!(r#"{"id":"b"}"#);
        assert!(!matches_output(&calls, &response));
    }

    fn task_stream_relay() -> Relay {
        let wire = WireRequest {
            path: "/v1/responses".into(),
            headers: Default::default(),
            body: json!({"tools": [{"name": "list-available-agents"}]}),
        };
        start_relay(RelayInput {
            provider: AgentProvider::Native(WireKind::OpenAi),
            upstream: None,
            approval: None,
            resume: None,
            agent_id: "agent",
            model_id: "model",
            turns: &[],
            headers: &HeaderMap::new(),
            retry: Some((RigHttp::new("http://127.0.0.1:9").expect("rig http"), wire)),
            memory: None,
            subscription: None,
            journal: None,
            builder: None,
            structured_schema: None,
            run_id: "run",
            stop_when: None,
            on_suspended: None,
            events: None,
        })
    }

    fn restore_cursor(round: usize) -> Cursor {
        Cursor {
            owner: "owner".into(),
            agent_id: "agent".into(),
            run_id: "run".into(),
            input: json!({}),
            stream: true,
            round,
            wire: json!({}),
            response: json!({"status": "completed", "output": []}),
            calls: vec![json!({
                "toolCallId": "c1",
                "toolName": "list-available-agents",
                "args": {}
            })],
            text: String::new(),
            positions: vec![],
            protected: vec![],
            status: "suspended".into(),
            claim: None,
            network: None,
            completed_steps: Vec::new(),
            funding_round: None,
            delivered: Vec::new(),
        }
    }

    #[test]
    fn restore_keeps_round_five_final_and_rejects_underflow_rounds() {
        for (round, remaining) in [(1, 5), (5, 1)] {
            let mut relay = task_stream_relay();
            assert!(relay.restore(restore_cursor(round)).is_ok());
            assert_eq!(
                relay.projection.tasks.as_ref().expect("tasks").remaining,
                remaining
            );
        }
        for round in [0, 6, 7, usize::MAX] {
            let mut relay = task_stream_relay();
            assert!(matches!(
                relay.restore(restore_cursor(round)),
                Err(StreamFailure::Invalid)
            ));
        }
    }
}
