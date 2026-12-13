use super::super::super::{
    factory_mastra_task_state::{Snapshot, to_llm_message},
    factory_mastra_task_store::answer,
    factory_mastra_task_tools::TaskTool,
};
use super::super::{task_events::Steps, task_wire};
use super::{
    Projection, Relay, STABLE_UUID, StreamFailure, StreamOutcome, StreamTurn, WireRequest, event,
};
use factory_turn::{
    responses_task_frames::{TaskFrame, TaskFrames},
    tool_call::ToolCall,
    turn_task_tools::TaskToolName,
};
use serde_json::{Value, json};

pub(super) struct Turn {
    active: Vec<TaskToolName>,
    frames: TaskFrames,
    pub(super) calls: Vec<ToolCall>,
    snapshot: Snapshot,
    pub(super) signal: Option<Value>,
    pub(super) steps: Steps,
    parts: Vec<Value>,
    remaining: u8,
}

impl Turn {
    pub(super) fn clear_pending(&mut self) {
        self.calls.clear();
        self.frames = TaskFrames::default();
    }

    pub(super) fn new(wire: &WireRequest, memory: &StreamTurn) -> Option<Box<Self>> {
        let active = wire.body["tools"]
            .as_array()?
            .iter()
            .map(|tool| task_wire::task_name(tool["name"].as_str()?))
            .collect::<Option<Vec<_>>>()?;
        if active.is_empty() {
            return None;
        }
        Some(Box::new(Self {
            active,
            frames: TaskFrames::default(),
            calls: Vec::new(),
            snapshot: Snapshot::recall(memory.task_history()),
            signal: None,
            steps: Steps::default(),
            parts: Vec::new(),
            remaining: 5,
        }))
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
                && item["name"] == call.name().as_str()
                && item["arguments"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .as_ref()
                    == Some(call.args())
        })
    }) && items.next().is_none()
}

fn payload(call: &ToolCall) -> Value {
    json!({"toolCallId":call.call_id(),"toolName":call.name().as_str(),"args":call.args(),"providerMetadata":{"openai":{"itemId":call.trigger()}}})
}

fn emit(out: &mut String, kind: &str, payload: &Value) {
    event(
        out,
        json!({"type":kind,"runId":STABLE_UUID,"from":"AGENT","payload":payload}),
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
        let Some(input) = turn
            .frames
            .observe(frame, &turn.active)
            .map_err(|_| StreamFailure::Invalid)?
        else {
            return Ok(());
        };
        let (kind, data) = match input {
            TaskFrame::InputStart { call_id, name } => (
                "tool-call-input-streaming-start",
                json!({"toolCallId":call_id,"toolName":name.as_str()}),
            ),
            TaskFrame::InputDelta {
                call_id,
                name,
                delta,
            } => (
                "tool-call-delta",
                json!({"toolCallId":call_id,"toolName":name.as_str(),"argsTextDelta":delta}),
            ),
            TaskFrame::InputEnd { call_id } => (
                "tool-call-input-streaming-end",
                json!({"toolCallId":call_id}),
            ),
            TaskFrame::Call(call) => {
                if turn.calls.iter().any(|c| c.call_id() == call.call_id()) {
                    return Err(StreamFailure::Invalid);
                }
                let data = payload(&call);
                turn.calls.push(call);
                ("tool-call", data)
            }
        };
        self.start(out);
        self.end_text(out);
        emit(out, kind, &data);
        Ok(())
    }
}

impl Relay {
    pub(super) async fn run_tasks(
        &mut self,
        response: Value,
        out: &mut String,
    ) -> Result<bool, StreamFailure> {
        let invalid = StreamFailure::Invalid;
        let turn = self.projection.tasks.as_mut().ok_or(invalid)?;
        if !matches_output(&turn.calls, &response) {
            return Err(invalid);
        }
        let retry = self.retry.as_mut().ok_or(invalid)?;
        let input = retry.wire.body["input"].as_array_mut().ok_or(invalid)?;
        let memory = self.memory.as_mut().ok_or(invalid)?;
        let (pool, thread) = memory.task_scope();
        let mut results = Vec::with_capacity(turn.calls.len());
        for call in turn.calls.drain(..) {
            let mut invocation = payload(&call);
            let tool = TaskTool::parse(call.name().as_str()).ok_or(invalid)?;
            invocation["result"] = match tool.validation_error(call.args()) {
                Some(error) => error,
                None => answer(pool, thread, tool, call.args()).await,
            };
            emit(out, "tool-result", &invocation);
            task_wire::append(input, &invocation);
            results.push(invocation);
        }
        turn.remaining -= 1;
        let more = turn.remaining > 0;
        if more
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
        if let Some(text) = text {
            input.push(json!({"role":"user","content":[{"type":"input_text","text":text}]}));
        }
        memory.record_tools(&results, turn.signal.as_ref());
        let mut step = turn
            .steps
            .record(&self.projection.ctx, &response, &results, text);
        step["stepResult"]["isContinued"] = more.into();
        if more {
            emit(out, "step-finish", &step);
            if let Some(status) = &mut self.projection.status {
                for mut invocation in results {
                    invocation["state"] = json!("result");
                    turn.parts
                        .push(json!({"type":"tool-invocation","toolInvocation":invocation}));
                }
                memory
                    .observation()
                    .advance(status, &turn.parts)
                    .map_err(|_| StreamFailure::Storage)?;
            }
            retry.pending = true;
            retry.remaining = 1;
            turn.frames = TaskFrames::default();
        } else {
            let saved = Self::persist(Some(memory), StreamOutcome::Tools).await?;
            self.projection.finish_run(out, step, saved, "max_steps");
        }
        Ok(more)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execute_only_the_confirmed_call_set() {
        let calls = [ToolCall::new(
            "c".into(),
            TaskToolName::Complete,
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
}
