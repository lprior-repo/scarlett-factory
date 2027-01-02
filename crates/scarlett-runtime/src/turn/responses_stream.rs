use rig_core::http_client::framing::SseFramer;
use serde_json::Value;

use crate::turn::step_observer::StepObserver;
use crate::turn::{FactoryError, anthropic_stream, turn_wire::WireKind};
use rig_core::wire::WireEvent;

pub struct StreamReducer {
    framer: SseFramer,
    terminal: Option<Value>,
    done: bool,
    messages: Option<anthropic_stream::Message>,
}

impl Default for StreamReducer {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamReducer {
    pub fn new() -> Self {
        Self::for_provider(WireKind::OpenAi)
    }

    pub fn for_provider(kind: WireKind) -> Self {
        Self {
            messages: matches!(kind, WireKind::Anthropic).then(anthropic_stream::Message::default),
            framer: SseFramer::new(),
            terminal: None,
            done: false,
        }
    }

    pub fn push(&mut self, chunk: &[u8], observer: &impl StepObserver) -> Result<(), FactoryError> {
        self.feed(chunk, observer, true)
    }

    pub fn push_observed(
        &mut self,
        chunk: &[u8],
        observer: &impl StepObserver,
    ) -> Result<(), FactoryError> {
        self.feed(chunk, observer, false)
    }

    fn feed(
        &mut self,
        chunk: &[u8],
        observer: &impl StepObserver,
        fail_fast: bool,
    ) -> Result<(), FactoryError> {
        let events: Vec<_> = self.framer.push(chunk).collect();
        for event in events {
            let event =
                event.map_err(|_| FactoryError::new("provider stream event is too large"))?;
            self.frame(&event.data, observer, fail_fast)?;
        }
        Ok(())
    }

    fn frame(
        &mut self,
        data: &str,
        observer: &impl StepObserver,
        fail_fast: bool,
    ) -> Result<(), FactoryError> {
        let data = data.trim();
        if data.is_empty() {
            return Ok(());
        }
        if data == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        if self.done || self.terminal.is_some() {
            return Ok(());
        }
        if let Some(state) = self.messages.as_mut() {
            let event = match anthropic_stream::classify(data.to_owned()) {
                WireEvent::Known(event) => event.fields,
                WireEvent::Unknown { .. } => return Ok(()),
                WireEvent::Corrupt(error) => {
                    return Err(FactoryError::new(format!(
                        "invalid Anthropic stream: {error}"
                    )));
                }
            };
            observer.event(&event);
            if let Some((message, _text)) = state.event(event, |_| {})? {
                self.terminal = Some(message);
            }
            return Ok(());
        }
        let mut event: Value = serde_json::from_str(data).map_err(|error| {
            FactoryError::new(format!("provider stream event is not JSON: {error}"))
        })?;
        observer.event(&event);
        let kind = event.get("type").and_then(Value::as_str);
        match kind {
            Some("error" | "response.failed") if fail_fast => {
                return Err(FactoryError::new(data));
            }
            Some("response.completed" | "response.incomplete") => {
                let has_response = event
                    .get("response")
                    .is_some_and(|response| response.is_object());
                if !has_response {
                    return Err(FactoryError::new(
                        "terminal response event has no response object",
                    ));
                }
                self.terminal = event.get_mut("response").map(Value::take);
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn require_complete(
        self,
        observer: &impl StepObserver,
    ) -> Result<Value, FactoryError> {
        if self.terminal.is_none() {
            observer.event(&serde_json::json!({"type":"stream.ended"}));
            return Err(FactoryError::new("incomplete provider stream"));
        }
        Ok(self.finish(observer))
    }

    pub fn finish(self, observer: &impl StepObserver) -> Value {
        match self.terminal {
            Some(response) => response,
            None => {
                observer.event(&serde_json::json!({"type": "stream.ended"}));
                serde_json::json!({"output": []})
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    const SSE: &str = "event: response.created\n\
data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\"}}\n\n\
event: response.output_text.delta\n\
data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n\
event: response.completed\n\
data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[]}}\n\n";

    struct Recorder(RefCell<Vec<String>>);

    impl StepObserver for Recorder {
        fn event(&self, event: &Value) {
            self.0
                .borrow_mut()
                .push(event["type"].as_str().unwrap_or_default().to_owned());
        }
    }

    fn reduce(chunks: &[&[u8]]) -> Result<(Value, Vec<String>), FactoryError> {
        let observer = Recorder(RefCell::new(Vec::new()));
        let mut reducer = StreamReducer::new();
        for chunk in chunks {
            reducer.push(chunk, &observer)?;
        }
        let body = reducer.finish(&observer);
        Ok((body, observer.0.into_inner()))
    }

    const RESPONSES_METADATA_SSE: &str = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\"one\"}\n\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\"one\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"usage\":{\"input_tokens\":3,\"output_tokens\":2,\"input_tokens_details\":{\"cached_tokens\":1}},\"output\":[]}}\n\n";
    const ANTHROPIC_SSE: &str = "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"content\":[],\"stop_reason\":\"initial_reason\",\"stop_sequence\":\"initial_sequence\",\"usage\":{\"input_tokens\":7,\"output_tokens\":1,\"cache_read_input_tokens\":4}}}\n\n\
data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ha\"}}\n\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ha\"}}\n\n\
data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\",\"signature\":\"\"}}\n\n\
data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"reason\"}}\n\n\
data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"ing\"}}\n\n\
data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig\"}}\n\n\
data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tool_1\",\"name\":\"lookup\",\"input\":{}}}\n\n\
data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"q\\\":\"}}\n\n\
data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"x\\\"}\"}}\n\n\
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":5}}\n\n\
data: {\"type\":\"message_delta\",\"delta\":{},\"usage\":{\"output_tokens_details\":{\"thinking_tokens\":2}}}\n\n\
data: {\"type\":\"message_stop\"}\n\n";

    fn reduce_anthropic(chunks: &[&[u8]]) -> Result<(Value, Vec<String>), FactoryError> {
        let observer = Recorder(RefCell::new(Vec::new()));
        let mut reducer = StreamReducer::for_provider(WireKind::Anthropic);
        for chunk in chunks {
            reducer.push(chunk, &observer)?;
        }
        let body = reducer.require_complete(&observer)?;
        Ok((body, observer.0.into_inner()))
    }

    #[test]
    fn chunking_does_not_change_events_or_body() -> Result<(), FactoryError> {
        let whole = reduce(&[SSE.as_bytes()])?;
        let bytewise: Vec<&[u8]> = SSE.as_bytes().chunks(1).collect();
        let split = reduce(&bytewise)?;
        assert_eq!(whole.1, split.1);
        assert_eq!(whole.0, split.0);
        assert_eq!(
            whole.1,
            [
                "response.created",
                "response.output_text.delta",
                "response.completed"
            ]
        );
        Ok(())
    }

    #[test]
    fn anthropic_blocks_metadata_and_usage_survive_deltas_and_chunking() -> Result<(), FactoryError>
    {
        let whole = reduce_anthropic(&[ANTHROPIC_SSE.as_bytes()])?;
        let bytewise: Vec<&[u8]> = ANTHROPIC_SSE.as_bytes().chunks(1).collect();
        let split = reduce_anthropic(&bytewise)?;

        assert_eq!(whole, split);
        assert_eq!(whole.0["stop_reason"], "tool_use");
        assert_eq!(whole.0["usage"]["cache_read_input_tokens"], 4);
        assert_eq!(whole.0["usage"]["input_tokens"], 7);
        assert_eq!(whole.0["usage"]["output_tokens"], 5);
        assert_eq!(
            whole.0["usage"]["output_tokens_details"]["thinking_tokens"],
            2
        );
        assert_eq!(whole.0["stop_sequence"], "initial_sequence");
        assert_eq!(
            whole.0["content"][0],
            serde_json::json!({"type":"text","text":"haha"})
        );
        assert_eq!(whole.0["content"][1]["thinking"], "reasoning");
        assert_eq!(whole.0["content"][1]["signature"], "sig");
        assert_eq!(whole.0["content"][2]["input"], serde_json::json!({"q":"x"}));
        assert_eq!(whole.1.last().map(String::as_str), Some("message_stop"));
        Ok(())
    }

    #[test]
    fn malformed_anthropic_tool_input_fails_closed() -> Result<(), FactoryError> {
        let malformed = b"data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"content\":[],\"usage\":{}}}\n\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tool_1\",\"name\":\"lookup\",\"input\":{}}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n";
        let observer = Recorder(RefCell::new(Vec::new()));
        let mut reducer = StreamReducer::for_provider(WireKind::Anthropic);
        assert!(reducer.push(malformed, &observer).is_err());
        Ok(())
    }

    #[test]
    fn responses_terminal_usage_metadata_survives_repeated_deltas_and_chunking()
    -> Result<(), FactoryError> {
        let whole = reduce(&[RESPONSES_METADATA_SSE.as_bytes()])?;
        let bytewise: Vec<&[u8]> = RESPONSES_METADATA_SSE.as_bytes().chunks(1).collect();
        let split = reduce(&bytewise)?;
        assert_eq!(whole, split);
        assert_eq!(whole.0["usage"]["input_tokens"], 3);
        assert_eq!(whole.0["usage"]["output_tokens"], 2);
        assert_eq!(whole.0["usage"]["input_tokens_details"]["cached_tokens"], 1);
        assert_eq!(
            whole
                .1
                .iter()
                .filter(|kind| kind.as_str() == "response.output_text.delta")
                .count(),
            2
        );
        Ok(())
    }

    #[test]
    fn finish_returns_completed_response_object() -> Result<(), FactoryError> {
        let (body, _) = reduce(&[SSE.as_bytes()])?;
        assert_eq!(
            body,
            serde_json::json!({"id": "resp_1", "status": "completed", "output": []})
        );
        Ok(())
    }

    #[test]
    fn incomplete_response_is_a_terminal_response() -> Result<(), FactoryError> {
        let observer = Recorder(RefCell::new(Vec::new()));
        let mut reducer = StreamReducer::new();
        let fixture = include_str!("../../tests/turn/fixtures/response-incomplete.sse");
        reducer.push(fixture.as_bytes(), &observer)?;
        let response = reducer.require_complete(&observer)?;
        assert_eq!(response["status"], "incomplete");
        assert_eq!(
            response["output"][0]["content"][0]["text"],
            "partial answer"
        );
        let events = observer.0.into_inner();
        assert_eq!(
            events.last().map(String::as_str),
            Some("response.incomplete")
        );
        assert!(!events.iter().any(|event| event == "stream.ended"));
        Ok(())
    }

    #[test]
    fn stream_without_completion_ends_with_no_output() -> Result<(), FactoryError> {
        let marker = SSE
            .find("event: response.completed")
            .ok_or_else(|| FactoryError::new("marker missing from fixture"))?;
        let (body, events) = reduce(&[&SSE.as_bytes()[..marker]])?;
        assert_eq!(body, serde_json::json!({"output": []}));
        assert_eq!(events.last().map(String::as_str), Some("stream.ended"));
        Ok(())
    }

    #[test]
    fn error_event_is_forwarded_to_the_observer() -> Result<(), FactoryError> {
        let failed = b"event: error\ndata: {\"type\":\"error\",\"message\":\"boom\"}\n\n";
        let observer = Recorder(RefCell::new(Vec::new()));
        let mut reducer = StreamReducer::new();
        reducer.push_observed(failed, &observer)?;
        assert_eq!(observer.0.into_inner(), vec!["error".to_owned()]);
        Ok(())
    }

    #[test]
    fn fail_fast_failure_frame_reaches_observer_before_propagating() {
        let failed = b"event: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"id\":\"resp_1\",\"status\":\"failed\",\"error\":{\"message\":\"boom\"}}}\n\n";
        let observer = Recorder(RefCell::new(Vec::new()));
        let mut reducer = StreamReducer::new();
        assert!(reducer.push(failed, &observer).is_err());
        assert_eq!(observer.0.into_inner(), vec!["response.failed".to_owned()]);
    }
}
