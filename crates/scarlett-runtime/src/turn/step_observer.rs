use serde_json::Value;

/// Observes every stream frame the reducer processes, in stream order.
///
/// Delivery contract (pinned by `responses_stream.rs`):
/// - Terminal frames (`response.completed`, `response.incomplete`) arrive
///   before the terminal response is captured, carrying `/response/usage`
///   when the provider states it; observers settle partial usage from them.
/// - Failure frames (`error`, `response.failed`) arrive before the failure
///   propagates as `Err`, so observers record the payload for retry or
///   closure before the stream fails.
/// - `stream.ended` is emitted exactly once when no terminal frame arrived.
pub trait StepObserver {
    fn event(&self, event: &Value);
}

pub struct NoObserver;

impl StepObserver for NoObserver {
    fn event(&self, _event: &Value) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::responses_stream::StreamReducer;

    struct Frames(std::cell::RefCell<Vec<Value>>);

    impl StepObserver for Frames {
        fn event(&self, event: &Value) {
            self.0.borrow_mut().push(event.clone());
        }
    }

    #[test]
    fn partial_usage_settles_from_incomplete_terminal_frame() {
        let stream = concat!(
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"half\"}\n\n",
            "event: response.incomplete\n",
            "data: {\"type\":\"response.incomplete\",\"response\":{\"id\":\"resp_1\",\"status\":\"incomplete\",\"usage\":{\"input_tokens\":11,\"output_tokens\":5,\"total_tokens\":16},\"output\":[]}}\n\n",
        );
        let observer = Frames(Default::default());
        let mut reducer = StreamReducer::new();
        reducer.push(stream.as_bytes(), &observer).unwrap();
        let body = reducer.require_complete(&observer).unwrap();
        assert_eq!(body["status"], "incomplete");
        assert_eq!(body["usage"]["input_tokens"], 11);
        assert_eq!(body["usage"]["output_tokens"], 5);
        let frames = observer.0.borrow();
        let types: Vec<_> = frames
            .iter()
            .map(|event| event["type"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(types, ["response.output_text.delta", "response.incomplete"]);
    }

    #[test]
    fn incomplete_without_usage_still_reaches_observer() {
        let stream = concat!(
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"half\"}\n\n",
            "event: response.incomplete\n",
            "data: {\"type\":\"response.incomplete\",\"response\":{\"id\":\"resp_1\",\"status\":\"incomplete\",\"output\":[]}}\n\n",
        );
        let observer = Frames(Default::default());
        let mut reducer = StreamReducer::new();
        reducer.push(stream.as_bytes(), &observer).unwrap();
        let body = reducer.require_complete(&observer).unwrap();
        assert_eq!(body["status"], "incomplete");
        assert!(body["usage"].is_null());
        assert_eq!(
            observer
                .0
                .borrow()
                .last()
                .and_then(|event| event["type"].as_str()),
            Some("response.incomplete")
        );
    }
}
