//! Reduces a streamed OpenAI Responses reply to the unary response object that
//! `TurnWire::read` consumes. Each event is reported to a [`StepObserver`] as
//! it is framed; the completed response's object is the reduced body.

use rig_core::http_client::framing::SseFramer;
use serde_json::Value;

use crate::FactoryError;
use crate::step_observer::StepObserver;

/// Accumulates a Responses SSE body fed in chunks of any size.
pub struct StreamReducer {
    framer: SseFramer,
    completed: Option<Value>,
}

impl Default for StreamReducer {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamReducer {
    pub fn new() -> Self {
        Self {
            framer: SseFramer::new(),
            completed: None,
        }
    }

    /// Feeds one body chunk. Events in it are reported in order.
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
        if data.is_empty() || data == "[DONE]" {
            return Ok(());
        }
        let event: Value = serde_json::from_str(data).map_err(|error| {
            FactoryError::new(format!("provider stream event is not JSON: {error}"))
        })?;
        match event["type"].as_str() {
            Some("error" | "response.failed") if fail_fast => {
                return Err(FactoryError::new(data.to_owned()));
            }
            Some("response.completed") => self.completed = Some(event["response"].clone()),
            _ => {}
        }
        observer.event(&event);
        Ok(())
    }

    /// The completed response object. A stream that ends before
    /// `response.completed` is a failed reply.
    pub fn finish(self) -> Result<Value, FactoryError> {
        self.completed
            .ok_or_else(|| FactoryError::new("provider stream ended before response.completed"))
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

    fn reduce(
        chunks: &[&[u8]],
    ) -> Result<(Result<Value, FactoryError>, Vec<String>), FactoryError> {
        let observer = Recorder(RefCell::new(Vec::new()));
        let mut reducer = StreamReducer::new();
        for chunk in chunks {
            reducer.push(chunk, &observer)?;
        }
        Ok((reducer.finish(), observer.0.into_inner()))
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
            body?,
            serde_json::json!({"id": "resp_1", "status": "completed", "output": []})
        );
        Ok(())
    }

    #[test]
    fn stream_without_completion_is_an_error() -> Result<(), FactoryError> {
        let marker = SSE
            .find("event: response.completed")
            .ok_or_else(|| FactoryError::new("marker missing from fixture"))?;
        let (body, _) = reduce(&[&SSE.as_bytes()[..marker]])?;
        assert!(body.is_err());
        Ok(())
    }

    #[test]
    fn failed_event_stops_the_reply() -> Result<(), FactoryError> {
        let failed = b"event: error\ndata: {\"type\":\"error\",\"message\":\"boom\"}\n\n";
        let observer = Recorder(RefCell::new(Vec::new()));
        let mut reducer = StreamReducer::new();
        let error = match reducer.push(failed, &observer) {
            Err(error) => error,
            Ok(()) => return Err(FactoryError::new("error event was accepted")),
        };
        assert!(error.to_string().contains("boom"));
        Ok(())
    }
}
