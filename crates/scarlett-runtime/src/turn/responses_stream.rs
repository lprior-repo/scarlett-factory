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
                WireEvent::Corrupt(_) => return Err(FactoryError::new("invalid Anthropic stream")),
            };
            observer.event(&event);
            if let Some((mut message, text)) = state.event(event, |_| {})? {
                message["content"] = serde_json::json!([{"type":"text","text":text}]);
                self.terminal = Some(message);
            }
            return Ok(());
        }
        let event: Value = serde_json::from_str(data).map_err(|error| {
            FactoryError::new(format!("provider stream event is not JSON: {error}"))
        })?;
        observer.event(&event);
        match event["type"].as_str() {
            Some("error" | "response.failed") if fail_fast => {
                return Err(FactoryError::new(data.to_owned()));
            }
            Some("response.completed" | "response.incomplete") if event["response"].is_object() => {
                self.terminal = Some(event["response"].clone());
            }
            Some("response.completed" | "response.incomplete") => {
                return Err(FactoryError::new(
                    "terminal response event has no response object",
                ));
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
