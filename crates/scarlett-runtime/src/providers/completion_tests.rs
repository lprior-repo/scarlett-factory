use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use rig_core::driver::Model;
use rig_core::http_client::{
    self, BoxedStream, Bytes, HttpClientExt, LazyBody, MultipartForm, Request, Response,
    StreamingResponse,
};

use super::*;

const ANTHROPIC: &str = include_str!("fixtures/anthropic-usage.sse");
const OPENAI_ZERO_PRICE: &str = concat!(
    "data: {\"id\":\"msg_test\",\"object\":\"chat.completion.chunk\",\"model\":\"fixture-model\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"finished\"},\"finish_reason\":\"stop\"}]}\n\n",
    "data: {\"id\":\"msg_test\",\"object\":\"chat.completion.chunk\",\"model\":\"fixture-model\",\"choices\":[],\"usage\":{\"prompt_tokens\":0,\"completion_tokens\":0,\"total_tokens\":0,\"cost\":0}}\n\n",
    "data: [DONE]\n\n",
);

const OPENAI_REFUSAL: &str = concat!(
    "data: {\"id\":\"msg_refusal\",\"object\":\"chat.completion.chunk\",\"model\":\"fixture-model\",\"choices\":[{\"index\":0,\"delta\":{\"refusal\":\"fixture refusal detail\"},\"finish_reason\":\"stop\"}]}\n\n",
    "data: [DONE]\n\n",
);

const OPENAI_CONTENT_FILTER: &str = concat!(
    "data: {\"id\":\"msg_refusal\",\"object\":\"chat.completion.chunk\",\"model\":\"fixture-model\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"content_filter\"}]}\n\n",
    "data: [DONE]\n\n",
);

#[derive(Clone)]
struct FixtureTransport(Bytes);

impl HttpClientExt for FixtureTransport {
    fn send(
        &self,
        _: Request<Bytes>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody>>> + 'static {
        async { panic!("fixture supports only SSE streaming") }
    }

    fn send_multipart(
        &self,
        _: Request<MultipartForm>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody>>> + 'static {
        async { panic!("fixture supports only SSE streaming") }
    }

    async fn send_streaming(&self, _: Request<Bytes>) -> http_client::Result<StreamingResponse> {
        let body: BoxedStream = Box::pin(futures::stream::iter([Ok(self.0.clone())]));
        Response::builder()
            .header("content-type", "text/event-stream")
            .body(body)
            .map_err(http_client::Error::Protocol)
    }
}

struct Replay {
    stream: RigChatStream,
    _driver: tokio::runtime::Runtime,
    samples: Arc<Mutex<Vec<CompletedUsage>>>,
    partial_samples: Arc<Mutex<Vec<PartialUsage>>>,
    before: SystemTime,
}

impl Replay {
    fn new(
        provider: &str,
        stream: impl FnOnce(CapturedUsage) -> Result<CompletionStream, ProviderError>,
    ) -> Self {
        let samples = Arc::new(Mutex::new(Vec::new()));
        let observed = Arc::clone(&samples);
        let observer = CompletionObserver::new(provider, move |sample| {
            observed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(sample);
        });
        let partial_samples = Arc::new(Mutex::new(Vec::new()));
        let observed_partial = Arc::clone(&partial_samples);
        let interrupted_observer = InterruptedCompletionObserver::new(provider, move |sample| {
            observed_partial
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(sample);
        });
        let before = SystemTime::now();
        let captured_usage = CapturedUsage::default();
        let streamed = stream(captured_usage.clone())
            .unwrap_or_else(|error| panic!("fixture stream must open: {error}"));
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            panic!("test runtime could not start");
        };
        Self {
            stream: RigChatStream::new(
                runtime.handle().clone(),
                streamed,
                captured_usage,
                Arc::new(AtomicBool::new(false)),
                Some(observer),
                Some(interrupted_observer),
                None,
                None,
            ),
            _driver: runtime,
            samples,
            partial_samples,
            before,
        }
    }

    fn anthropic(model: &str, sse: impl Into<Bytes>) -> Self {
        let config = AnthropicConfig::new("fixture-key");
        let sse = sse.into();
        let model = model.to_owned();
        Self::new("anthropic", move |captured_usage| {
            config
                .connect(
                    SessionHeaderClient::new(FixtureTransport(sse))
                        .with_usage_capture(captured_usage),
                )
                .completion(model)
                .stream(CompletionRequest::new("hello").max_tokens(64))
        })
    }

    fn samples(&self) -> Vec<CompletedUsage> {
        self.samples
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn partial_samples(&self) -> Vec<PartialUsage> {
        self.partial_samples
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn finish(&mut self) -> (CompletedUsage, Value) {
        let tail = self.stream.by_ref().collect::<Result<Vec<_>, _>>();
        let Ok(tail) = tail else {
            panic!("fixture must complete: {tail:?}");
        };
        let Ok([sample]) = <[CompletedUsage; 1]>::try_from(self.samples()) else {
            panic!("expected one completion");
        };
        let [usage] = tail.as_slice() else {
            panic!("expected exactly one final usage chunk, got {tail:?}");
        };
        (sample, usage.clone())
    }

    fn text_only(&mut self) {
        let Some(Ok(text)) = self.stream.next() else {
            panic!("fixture text must precede the terminal frame");
        };
        assert_eq!(
            text,
            json!({
                "object": "chat.completion.chunk",
                "choices": [{"index": 0, "delta": {"content": "finished"}, "finish_reason": null}]
            })
        );
        assert!(self.samples().is_empty());
    }
}

#[test]
fn anthropic_replay_hands_off_directional_and_detail_counts_once() {
    let mut replay = Replay::anthropic("fixture-request-model", ANTHROPIC);
    replay.text_only();
    let (sample, older_data) = replay.finish();
    assert_eq!(sample.provider.as_deref(), Some("anthropic"));
    assert_eq!(sample.model.as_deref(), Some("fixture-effective-model"));
    assert!(replay.before <= sample.started_at);
    assert!(sample.started_at <= sample.ended_at);
    assert!(sample.ended_at <= SystemTime::now());
    assert_eq!(sample.usage.input_tokens, Some(23));
    assert_eq!(sample.usage.cache_creation_input_tokens, Some(7));
    assert_eq!(sample.usage.total_tokens, Some(26));
    assert_eq!(sample.usage.output_tokens, Some(3));
    assert_eq!(sample.usage.cached_input_tokens, Some(5));
    assert_eq!(sample.usage.reasoning_tokens, Some(2));
    assert_eq!(sample.usage.cost, None);
    assert_eq!(
        sample.billable,
        BillableTokens {
            uncached_input: Some(11),
            cached_input_read: Some(5),
            cache_write: Some(7),
            output: Some(3),
            ..BillableTokens::default()
        }
    );
    assert_eq!(
        older_data,
        json!({
            "object": "chat.completion.chunk",
            "choices": [{"index": 0, "delta": {}, "finish_reason": null}],
            "usage": {"total_tokens": 26, "cost_usd": null}
        })
    );
    assert!(replay.stream.next().is_none());
    assert_eq!(replay.samples(), [sample]);
}

#[test]
fn anthropic_replay_keeps_reported_zero_and_does_not_fill_absent_directions() {
    let fixture = ANTHROPIC
        .replace(
            "\"input_tokens\":11,\"cache_read_input_tokens\":5,\"cache_creation_input_tokens\":7",
            "\"cache_read_input_tokens\":0",
        )
        .replace("\"output_tokens\":3", "\"output_tokens\":0")
        .replace("\"thinking_tokens\":2", "\"thinking_tokens\":0");
    let mut replay = Replay::anthropic("fixture-request-model", fixture);
    replay.text_only();
    let (sample, older_data) = replay.finish();
    assert_eq!(sample.usage.input_tokens, None);
    assert_eq!(sample.usage.output_tokens, Some(0));
    assert_eq!(sample.usage.cached_input_tokens, Some(0));
    assert_eq!(sample.usage.reasoning_tokens, Some(0));
    assert_eq!(sample.usage.cost, None);
    assert_eq!(
        older_data["usage"],
        json!({"total_tokens": null, "cost_usd": null})
    );

    let fixture = ANTHROPIC
        .replace(
            "\"input_tokens\":11,\"cache_read_input_tokens\":5,\"cache_creation_input_tokens\":7",
            "\"input_tokens\":0",
        )
        .replace("\"output_tokens\":3,", "");
    let mut replay = Replay::anthropic("fixture-request-model", fixture);
    replay.text_only();
    let (sample, _) = replay.finish();
    assert_eq!(sample.usage.input_tokens, Some(0));
    assert_eq!(sample.usage.output_tokens, None);
    assert_eq!(sample.usage.reasoning_tokens, Some(2));
}

#[test]
fn anthropic_replay_keeps_terminal_input_zero_when_no_input_was_in_message_start() {
    let fixture = ANTHROPIC.replace("\"input_tokens\":11,", "").replace(
        "\"output_tokens\":3",
        "\"input_tokens\":0,\"output_tokens\":3",
    );
    let mut replay = Replay::anthropic("fixture-request-model", fixture);
    replay.text_only();
    let (sample, older_data) = replay.finish();
    assert_eq!(sample.usage.input_tokens, Some(12));
    assert_eq!(
        sample.billable.uncached_input, None,
        "a gateway's filler zero is not a count"
    );
    assert_eq!(sample.usage.output_tokens, Some(3));
    assert_eq!(sample.usage.cost, None);
    assert_eq!(
        older_data["usage"],
        json!({"total_tokens": null, "cost_usd": null})
    );
}

#[test]
fn anthropic_replay_keeps_catalog_partial_and_complete_prices() {
    for (cache_split, expected, older_cost) in [
        ("", 0.0000795, Value::Null),
        (
            ",\"cache_creation\":{\"ephemeral_5m_input_tokens\":7,\"ephemeral_1h_input_tokens\":0}",
            0.00010575,
            json!(0.00010575),
        ),
    ] {
        let fixture = ANTHROPIC.replace(
            "\"cache_creation_input_tokens\":7",
            &format!("\"cache_creation_input_tokens\":7{cache_split}"),
        );
        let mut replay = Replay::anthropic("claude-sonnet-4-6", fixture);
        replay.text_only();
        let (sample, older_data) = replay.finish();
        let cost = sample.usage.cost.expect("catalog price");
        assert_eq!(cost.is_complete(), !older_cost.is_null());
        assert!((cost.total - expected).abs() < 1e-12);
        match older_cost.as_f64() {
            None => assert!(older_data["usage"]["cost_usd"].is_null()),
            Some(expected) => assert!(
                older_data["usage"]["cost_usd"]
                    .as_f64()
                    .is_some_and(|actual| (actual - expected).abs() < 1e-12)
            ),
        }
    }
}

#[test]
fn ended_call_with_no_usage_still_has_one_completion_but_no_older_usage_chunk() {
    let fixture = ANTHROPIC
        .replace(
            ",\"usage\":{\"input_tokens\":11,\"cache_read_input_tokens\":5,\"cache_creation_input_tokens\":7}",
            "",
        )
        .replace(
            ",\"usage\":{\"output_tokens\":3,\"output_tokens_details\":{\"thinking_tokens\":2}}",
            "",
        );
    let mut replay = Replay::anthropic("fixture-request-model", fixture);
    replay.text_only();
    assert!(replay.stream.next().is_none());
    let Ok([sample]) = <[CompletedUsage; 1]>::try_from(replay.samples()) else {
        panic!("expected one no-usage completion");
    };
    assert_eq!(sample.usage.input_tokens, None);
    assert_eq!(sample.usage.output_tokens, None);
    assert_eq!(sample.usage.cached_input_tokens, None);
    assert_eq!(sample.usage.reasoning_tokens, None);
    assert_eq!(sample.usage.cost, None);
}

#[test]
fn interrupted_usage_is_observed_once_after_truncation_or_cancellation() {
    let (incomplete, _) = ANTHROPIC
        .split_once("event: message_delta")
        .unwrap_or_else(|| panic!("fixture must contain a terminal delta"));
    let mut replay = Replay::anthropic("fixture-request-model", incomplete);
    replay.text_only();
    assert!(matches!(replay.stream.next(), Some(Err(_))));
    assert!(replay.stream.next().is_none());
    assert!(replay.samples().is_empty());
    let Ok([partial]) = <[PartialUsage; 1]>::try_from(replay.partial_samples()) else {
        panic!("expected exactly one partial usage record");
    };
    assert_eq!(partial.provider.as_deref(), Some("anthropic"));
    assert_eq!(partial.model.as_deref(), Some("fixture-effective-model"));
    assert!(replay.before <= partial.started_at);
    assert!(partial.started_at <= partial.interrupted_at);
    assert_eq!(partial.usage.input_tokens, Some(23));
    assert_eq!(partial.usage.cache_creation_input_tokens, Some(7));
    assert_eq!(partial.usage.cached_input_tokens, Some(5));
    assert_eq!(partial.usage.output_tokens, None);
    assert_eq!(partial.usage.total_tokens, None);
    assert!(replay.stream.next().is_none());
    assert_eq!(replay.partial_samples(), [partial]);

    let mut replay = Replay::anthropic("fixture-request-model", ANTHROPIC);
    replay.text_only();
    replay.stream.cancel.store(true, Ordering::Relaxed);
    assert!(matches!(replay.stream.next(), Some(Err(_))));
    assert!(replay.stream.next().is_none());
    assert!(replay.samples().is_empty());
    let Ok([partial]) = <[PartialUsage; 1]>::try_from(replay.partial_samples()) else {
        panic!("expected exactly one partial usage record after cancellation");
    };
    assert_eq!(partial.usage.input_tokens, Some(23));
    assert_eq!(partial.usage.cache_creation_input_tokens, Some(7));
    assert_eq!(partial.usage.cached_input_tokens, Some(5));
    assert_eq!(partial.usage.output_tokens, Some(3));
    assert!(partial.started_at <= partial.interrupted_at);
    assert!(replay.stream.next().is_none());
    assert_eq!(replay.partial_samples(), [partial]);
}

#[test]
fn immediate_cancellation_records_only_available_partial_usage() {
    let mut replay = Replay::anthropic("fixture-request-model", ANTHROPIC);
    replay.stream.cancel.store(true, Ordering::Relaxed);
    assert!(matches!(replay.stream.next(), Some(Err(_))));
    assert!(replay.stream.next().is_none());
    assert!(replay.samples().is_empty());
    let Ok([partial]) = <[PartialUsage; 1]>::try_from(replay.partial_samples()) else {
        panic!("expected exactly one partial usage record after immediate cancellation");
    };
    assert_eq!(partial.provider.as_deref(), Some("anthropic"));
    assert_eq!(partial.model.as_deref(), Some("fixture-request-model"));
    assert_eq!(partial.usage.input_tokens, None);
    assert_eq!(partial.usage.output_tokens, None);
    assert_eq!(partial.usage.cached_input_tokens, None);
    assert_eq!(partial.usage.cache_creation_input_tokens, None);
    assert_eq!(partial.usage.total_tokens, None);
    assert!(partial.started_at <= partial.interrupted_at);
    assert_eq!(replay.partial_samples(), [partial]);
}

fn replay_chat(sse: impl Into<Bytes>) -> Replay {
    let wire = OpenAIConfig::new("fixture-key").chat("fixture-model");
    Replay::new("gateway", |_| {
        Model::new(wire, FixtureTransport(sse.into())).stream(CompletionRequest::new("hello"))
    })
}

#[test]
fn openai_chat_refusal_ends_the_adapter_stream_with_a_generic_failure() {
    for fixture in [OPENAI_REFUSAL, OPENAI_CONTENT_FILTER] {
        let mut replay = replay_chat(fixture);
        let result = replay.stream.by_ref().collect::<Result<Vec<_>, _>>();

        let Err(error) = result else {
            panic!("a provider refusal must fail the chat stream");
        };
        assert_eq!(error.to_string(), "provider refused completion");
        assert!(replay.stream.next().is_none());
    }
}

#[test]
fn openai_chat_replay_preserves_explicit_zero_price_in_both_handoffs() {
    let mut replay = replay_chat(OPENAI_ZERO_PRICE);
    replay.text_only();
    let (sample, older_data) = replay.finish();
    assert_eq!(sample.provider.as_deref(), Some("gateway"));
    assert_eq!(sample.usage.input_tokens, Some(0));
    assert_eq!(sample.usage.output_tokens, Some(0));
    assert_eq!(
        sample.usage.cost,
        Some(rig_core::completion::Cost::from_total(0.0))
    );
    assert_eq!(
        older_data["usage"],
        json!({"total_tokens": 0, "cost_usd": 0.0})
    );
}

#[test]
fn openai_chat_reported_invalid_price_is_not_absent_or_free() {
    let fixture = OPENAI_ZERO_PRICE.replace("\"cost\":0", "\"cost\":-1");
    let mut replay = replay_chat(fixture);
    replay.text_only();
    let (sample, _) = replay.finish();
    assert_eq!(sample.usage.cost.map(|cost| cost.total), Some(-1.0));
}

#[test]
fn openai_chat_total_does_not_turn_a_missing_output_into_reported_zero() {
    let fixture = OPENAI_ZERO_PRICE.replace("\"completion_tokens\":0,", "");
    let mut replay = replay_chat(fixture);
    replay.text_only();
    let (sample, older_data) = replay.finish();
    assert_eq!(sample.usage.input_tokens, Some(0));
    assert_eq!(sample.usage.output_tokens, None);
    assert_eq!(
        sample.usage.cost,
        Some(rig_core::completion::Cost::from_total(0.0))
    );
    assert_eq!(
        older_data["usage"],
        json!({"total_tokens": 0, "cost_usd": 0.0})
    );
}
