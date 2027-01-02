use std::collections::HashMap;

use serde_json::{Value, json};

use crate::units::run_api::sessions::{TurnEventSink, TurnFailure};

struct AssistantMessage {
    text: String,
    model: Option<String>,
}

struct ToolCall {
    name: String,
    started: bool,
}

pub(super) struct EventTranslator {
    turn_id: String,
    messages: HashMap<String, AssistantMessage>,
    tools: HashMap<String, ToolCall>,
    pub(super) output: Option<String>,
}

impl EventTranslator {
    pub(super) fn new(turn_id: String) -> Self {
        Self {
            turn_id,
            messages: HashMap::new(),
            tools: HashMap::new(),
            output: None,
        }
    }

    pub(super) async fn apply(
        &mut self,
        event: Value,
        sink: &TurnEventSink,
    ) -> Result<(), TurnFailure> {
        match event["type"].as_str() {
            Some("message_start") if event["message"]["role"] == "assistant" => {
                self.start_message(&event)?;
            }
            Some("message_update") if event["event"]["type"] == "text-delta" => {
                let id = required_str(&event, "id")?;
                let delta = required_str(&event["event"], "delta")?;
                let message = self.messages.get_mut(id).ok_or_else(|| {
                    turn_failure(
                        format!("Text delta for unknown assistant message {id}"),
                        None,
                    )
                })?;
                message.text.push_str(delta);
                self.emit(
                    sink,
                    "run.session.assistant_delta",
                    json!({"turn_id":self.turn_id,"delta":delta}),
                )
                .await?;
            }
            Some("message_end") => {
                let id = required_str(&event, "id")?;
                if let Some(message) = self.messages.remove(id) {
                    self.output = Some(message.text.clone());
                    self.emit(
                        sink,
                        "run.session.assistant_message",
                        json!({"turn_id":self.turn_id,"text":message.text,"model":message.model,"usage":event["usage"]}),
                    )
                    .await?;
                }
            }
            Some("tool_input_start") => {
                let id = required_str(&event, "toolCallId")?.to_owned();
                let name = required_str(&event, "toolName")?.to_owned();
                self.tools.insert(
                    id,
                    ToolCall {
                        name,
                        started: false,
                    },
                );
            }
            Some("tool_input_delta") => {
                let id = required_str(&event, "toolCallId")?;
                required_str(&event, "argsTextDelta")?;
                if !self.tools.contains_key(id) {
                    return Err(turn_failure(
                        format!("Tool arguments for unknown call {id}"),
                        None,
                    ));
                }
            }
            Some("tool_input_end") => {
                let id = required_str(&event, "toolCallId")?;
                if !self.tools.contains_key(id) {
                    return Err(turn_failure(
                        format!("Tool input ended for unknown call {id}"),
                        None,
                    ));
                }
            }
            Some("tool_start") => {
                let id = required_str(&event, "toolCallId")?;
                let name = required_str(&event, "toolName")?.to_owned();
                let call = self.tools.entry(id.to_owned()).or_insert_with(|| ToolCall {
                    name: name.clone(),
                    started: false,
                });
                call.name = name;
                if !call.started {
                    let arguments = event["args"].clone();
                    self.start_tool(sink, id, arguments).await?;
                }
            }
            Some("tool_end") => {
                let id = required_str(&event, "toolCallId")?;
                let call = self.tools.remove(id).ok_or_else(|| {
                    turn_failure(format!("Tool result for unknown call {id}"), None)
                })?;
                if !call.started {
                    return Err(turn_failure(
                        format!("Tool result arrived before call {id} started"),
                        None,
                    ));
                }
                self.emit(
                    sink,
                    "run.session.tool_call.completed",
                    json!({"turn_id":self.turn_id,"tool_name":call.name,"tool_call_id":id,"output":event["result"],"is_error":event["isError"].as_bool().unwrap_or(false)}),
                )
                .await?;
            }
            _ => {}
        }
        Ok(())
    }

    fn start_message(&mut self, event: &Value) -> Result<(), TurnFailure> {
        let message = &event["message"];
        let id = required_str(message, "id")?.to_owned();
        if self.messages.contains_key(&id) {
            return Err(turn_failure(
                format!("Duplicate assistant message {id}"),
                None,
            ));
        }
        let text = message["content"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| part["type"] == "text")
            .filter_map(|part| part["text"].as_str())
            .collect();
        self.messages.insert(
            id.clone(),
            AssistantMessage {
                text,
                model: message["content"]["metadata"]["modelId"]
                    .as_str()
                    .map(str::to_owned),
            },
        );
        Ok(())
    }

    async fn start_tool(
        &mut self,
        sink: &TurnEventSink,
        id: &str,
        arguments: Value,
    ) -> Result<(), TurnFailure> {
        let call = self
            .tools
            .get_mut(id)
            .ok_or_else(|| turn_failure(format!("Tool start for unknown call {id}"), None))?;
        call.started = true;
        let name = call.name.clone();
        self.emit(
            sink,
            "run.session.tool_call.started",
            json!({"turn_id":self.turn_id,"tool_name":name,"tool_call_id":id,"arguments":arguments}),
        )
        .await
    }

    async fn emit(
        &self,
        sink: &TurnEventSink,
        name: &'static str,
        properties: Value,
    ) -> Result<(), TurnFailure> {
        (sink)(name, properties, None)
            .await
            .map(|_| ())
            .map_err(|error| turn_failure(error, self.output.clone()))
    }
}

pub(super) fn turn_failure(error: String, output: Option<String>) -> TurnFailure {
    let code = if error.contains("denied") || error.contains("not allowed") {
        "tool_denied"
    } else {
        "agent_error"
    };
    TurnFailure {
        error,
        output,
        code,
        retryable: false,
    }
}

fn required_str<'a>(value: &'a Value, field: &str) -> Result<&'a str, TurnFailure> {
    value[field].as_str().ok_or_else(|| {
        turn_failure(
            format!("Controller event is missing string field {field}"),
            None,
        )
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};

    use super::EventTranslator;
    use crate::units::run_api::sessions::{SessionEvent, TurnEventSink, Ulid};

    fn recording_sink() -> (TurnEventSink, Arc<Mutex<Vec<(String, Value)>>>) {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let output = recorded.clone();
        let sink: TurnEventSink = Arc::new(
            move |name: &'static str, properties: Value, _controller_seq| {
                let output = output.clone();
                Box::pin(async move {
                    output
                        .lock()
                        .map_err(|_| "sink poisoned".to_owned())?
                        .push((name.to_owned(), properties.clone()));
                    Ok(SessionEvent {
                        seq: 1,
                        session_id: Ulid::new(),
                        run_id: Ulid::new(),
                        ts: jiff::Timestamp::UNIX_EPOCH,
                        event: name.to_owned(),
                        properties,
                    })
                })
            },
        );
        (sink, recorded)
    }

    fn message_start() -> Value {
        message_start_for("message-1")
    }

    fn message_start_for(id: &str) -> Value {
        json!({"type":"message_start","message":{"id":id,"role":"assistant","content":{"parts":[],"metadata":{"modelId":"model-1","provider":"provider-1"}}}})
    }

    #[tokio::test]
    async fn translates_assistant_and_tool_stream_in_order() {
        let (sink, recorded) = recording_sink();
        let mut translator = EventTranslator::new("turn-1".to_owned());
        for event in [
            message_start(),
            json!({"type":"message_update","id":"message-1","event":{"type":"text-delta","delta":"Hello"}}),
            json!({"type":"usage","usage":{"input":99,"output":99}}),
            json!({"type":"message_end","id":"message-1","usage":{"input":3,"output":2}}),
            json!({"type":"tool_input_start","toolCallId":"call-1","toolName":"view"}),
            json!({"type":"tool_input_delta","toolCallId":"call-1","argsTextDelta":"{\"path\":"}),
            json!({"type":"tool_input_delta","toolCallId":"call-1","argsTextDelta":"\"a.rs\"}"}),
            json!({"type":"tool_input_end","toolCallId":"call-1"}),
            json!({"type":"tool_start","toolCallId":"call-1","toolName":"view","args":{"path":"a.rs"}}),
            json!({"type":"tool_end","toolCallId":"call-1","result":{"content":"ok"},"isError":false}),
        ] {
            translator.apply(event, &sink).await.unwrap();
        }
        let events = recorded.lock().unwrap();
        let names: Vec<_> = events.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "run.session.assistant_delta",
                "run.session.assistant_message",
                "run.session.tool_call.started",
                "run.session.tool_call.completed",
            ]
        );
        assert_eq!(events[1].1["text"], "Hello");
        assert_eq!(events[1].1["model"], "model-1");
        assert_eq!(events[1].1["usage"], json!({"input":3,"output":2}));
        assert_eq!(events[2].1["arguments"], json!({"path":"a.rs"}));
        assert_eq!(events[3].1["output"], json!({"content":"ok"}));
        assert_eq!(translator.output.as_deref(), Some("Hello"));
    }

    #[tokio::test]
    async fn each_completion_message_carries_only_its_own_usage() {
        let (sink, recorded) = recording_sink();
        let mut translator = EventTranslator::new("turn-1".to_owned());
        for event in [
            message_start_for("message-1"),
            json!({"type":"message_end","id":"message-1","usage":{"input":3,"output":0}}),
            message_start_for("message-2"),
            json!({"type":"message_update","id":"message-2","event":{"type":"text-delta","delta":"done"}}),
            json!({"type":"message_end","id":"message-2","usage":{"input":5,"output":2}}),
            message_start_for("message-3"),
            json!({"type":"message_end","id":"message-3"}),
        ] {
            translator.apply(event, &sink).await.unwrap();
        }
        let events = recorded.lock().unwrap();
        let messages: Vec<_> = events
            .iter()
            .filter(|(name, _)| name == "run.session.assistant_message")
            .map(|(_, properties)| properties)
            .collect();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["usage"], json!({"input":3,"output":0}));
        assert_eq!(messages[1]["usage"], json!({"input":5,"output":2}));
        assert_eq!(messages[2]["usage"], Value::Null);
    }

    #[tokio::test]
    async fn tool_start_uses_native_arguments_after_malformed_stream_input() {
        let (sink, recorded) = recording_sink();
        let mut translator = EventTranslator::new("turn-1".to_owned());
        for event in [
            json!({"type":"tool_input_start","toolCallId":"call-1","toolName":"view"}),
            json!({"type":"tool_input_delta","toolCallId":"call-1","argsTextDelta":"not-json"}),
            json!({"type":"tool_input_end","toolCallId":"call-1"}),
            json!({"type":"tool_start","toolCallId":"call-1","toolName":"view","args":{}}),
        ] {
            translator.apply(event, &sink).await.unwrap();
        }
        let events = recorded.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, "run.session.tool_call.started");
        assert_eq!(events[0].1["arguments"], json!({}));
    }

    #[tokio::test]
    async fn sink_failure_is_returned_to_turn_driver() {
        let sink: TurnEventSink =
            Arc::new(|_, _, _| Box::pin(async { Err("store unavailable".to_owned()) }));
        let mut translator = EventTranslator::new("turn-1".to_owned());
        translator.apply(message_start(), &sink).await.unwrap();
        let failure = translator.apply(json!({"type":"message_update","id":"message-1","event":{"type":"text-delta","delta":"Hello"}}), &sink).await.unwrap_err();
        assert_eq!(failure.error, "store unavailable");
    }
}
