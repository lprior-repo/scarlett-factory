use std::{convert::Infallible, sync::Arc, time::Duration};

use axum::{Router, body::to_bytes, routing::post};
use factory_turn::{
    provider::WireRequest,
    rig_http::{RigHttp, StreamReply},
};
use tokio::{net::TcpListener, sync::Notify, task::JoinSet, time::timeout};

use super::*;

const WAIT: Duration = Duration::from_secs(5);
const OPENAI_DELTA: &str = concat!(
    ": heartbeat\r\n\r\n",
    "event: response.output_text.delta\r\n",
    "data: {\"type\":\"response.output_text.delta\",\r\n",
    "data: \"item_id\":\"msg_1\",\"delta\":\"hé\"}\r\n\r\n",
);
const OPENAI_END: &str = concat!(
    "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"delta\":\"llo\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"output\":[{\"id\":\"msg_1\",\"content\":[{\"type\":\"output_text\",\"text\":\"héllo\"}]}]}}\n\n",
);
const ANTHROPIC_DELTA: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_2\",\"content\":[],\"usage\":{\"input_tokens\":2}}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hé\"}}\n\n",
);
const ANTHROPIC_END: &str = concat!(
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"llo\"}}\n\n",
    "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7},\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);
const MISTRAL_DELTA: &str = concat!(
    "data: {\"object\":\"chat.completion.chunk\",\"id\":\"cmpl_1\",\"model\":\"mistral-small-latest\",\"created\":1700000000,\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"},\"finish_reason\":null}]}\n\n",
    "data: {\"object\":\"chat.completion.chunk\",\"id\":\"cmpl_1\",\"model\":\"mistral-small-latest\",\"created\":1700000000,\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hé\"},\"finish_reason\":null}]}\n\n",
);
const MISTRAL_END: &str = concat!(
    "data: {\"object\":\"chat.completion.chunk\",\"id\":\"cmpl_1\",\"model\":\"mistral-small-latest\",\"created\":1700000000,\"choices\":[{\"index\":0,\"delta\":{\"content\":\"llo\"},\"finish_reason\":null}]}\n\n",
    "data: {\"object\":\"chat.completion.chunk\",\"id\":\"cmpl_1\",\"model\":\"mistral-small-latest\",\"created\":1700000000,\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: {\"object\":\"chat.completion.chunk\",\"id\":\"cmpl_1\",\"model\":\"mistral-small-latest\",\"choices\":[],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2,\"total_tokens\":6}}\n\n",
    "data: [DONE]\n\n",
);

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn gated_provider(
    prefix: &'static str,
    suffix: &'static str,
    keep_open: bool,
) -> Result<(StreamReply, Arc<Notify>, JoinSet<()>), Box<dyn std::error::Error>> {
    let bytes = prefix.as_bytes();
    let split = prefix
        .find('é')
        .map_or(bytes.len() / 2, |offset| offset + 1);
    let (head, rest) = bytes.split_at(split);
    let release = Arc::new(Notify::new());
    let gate = Arc::clone(&release);
    let app = Router::new().route(
        "/v1/fixture",
        post(move || {
            let gate = Arc::clone(&gate);
            async move {
                let first = stream::iter(
                    [head, rest].map(|bytes| Ok::<_, Infallible>(Bytes::from_static(bytes))),
                );
                let terminal = stream::once(async move {
                    gate.notified().await;
                    Ok(Bytes::from_static(suffix.as_bytes()))
                });
                let after = stream::poll_fn(move |_| {
                    if keep_open {
                        std::task::Poll::Pending
                    } else {
                        std::task::Poll::Ready(None)
                    }
                });
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    Body::from_stream(first.chain(terminal).chain(after)),
                )
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let mut tasks = JoinSet::new();
    tasks.spawn(async move {
        axum::serve(listener, app).await.expect("local test server");
    });
    let http = RigHttp::new(format!("http://{addr}/v1"))?;
    let wire = WireRequest {
        path: "/fixture".to_owned(),
        headers: Default::default(),
        body: json!({"stream": true}),
    };
    let response = timeout(WAIT, http.send_stream(&wire)).await??;
    assert_eq!(response.status, 200);
    Ok((response, release, tasks))
}

fn events(bytes: &[u8]) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let events = std::str::from_utf8(bytes)?
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|line| *line != "[DONE]")
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    Ok(events)
}

async fn test_relay(
    provider: AgentProvider,
    upstream: StreamReply,
) -> Result<axum::response::Response, tokio::time::error::Elapsed> {
    timeout(
        WAIT,
        relay(RelayInput {
            provider,
            upstream,
            agent_id: "agent",
            model_id: "model",
            turns: &[],
            headers: &HeaderMap::new(),
            retry: None,
            memory: None,
            thread_scope: None,
            framing: Framing::Sse,
            run_id: STABLE_UUID,
        }),
    )
    .await
}

async fn check_stream(
    provider: AgentProvider,
    prefix: &'static str,
    suffix: &'static str,
    id: &str,
) -> TestResult {
    let (upstream, release, _server) = gated_provider(prefix, suffix, true).await?;
    let response = test_relay(provider, upstream).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    let mut body = response.into_body().into_data_stream();
    let first = timeout(WAIT, body.next())
        .await?
        .ok_or("missing first downstream chunk")??;
    let initial = events(&first)?;
    assert_eq!(
        initial
            .iter()
            .map(|event| &event["type"])
            .collect::<Vec<_>>(),
        ["start", "step-start", "text-start", "text-delta"]
    );
    assert_eq!(initial[3]["payload"], json!({"id":id,"text":"hé"}));

    release.notify_one();
    let tail = timeout(WAIT, to_bytes(Body::from_stream(body), 64 * 1024)).await??;
    let terminal = events(&tail)?;
    assert_eq!(
        terminal
            .iter()
            .map(|event| &event["type"])
            .collect::<Vec<_>>(),
        ["text-delta", "text-end", "step-finish", "finish"]
    );
    assert_eq!(terminal[0]["payload"], json!({"id":id,"text":"llo"}));
    assert_eq!(terminal[3]["payload"]["output"]["text"], "héllo");
    assert_eq!(terminal[3]["payload"]["stopCause"], "model_finished");
    if provider == AgentProvider::Chat(factory_turn::rig_boundary::ChatProvider::Mistral) {
        assert_eq!(terminal[2]["payload"]["output"]["usage"]["totalTokens"], 6);
    }
    assert!(tail.ends_with(DONE.as_bytes()));
    Ok(())
}

#[tokio::test]
async fn openai_releases_text_before_eof() -> TestResult {
    check_stream(
        AgentProvider::Native(WireKind::OpenAi),
        OPENAI_DELTA,
        OPENAI_END,
        "msg_1",
    )
    .await
}

#[tokio::test]
async fn anthropic_releases_text_before_eof() -> TestResult {
    check_stream(
        AgentProvider::Native(WireKind::Anthropic),
        ANTHROPIC_DELTA,
        ANTHROPIC_END,
        STABLE_UUID,
    )
    .await
}

#[tokio::test]
async fn mistral_releases_chat_text_before_finish() -> TestResult {
    check_stream(
        AgentProvider::Chat(factory_turn::rig_boundary::ChatProvider::Mistral),
        MISTRAL_DELTA,
        MISTRAL_END,
        STABLE_UUID,
    )
    .await
}

#[tokio::test]
async fn mistral_replays_text_arrays_usage_and_clean_eof() -> TestResult {
    let expected: Value = serde_json::from_str(include_str!(
        "../../app/tests/fixtures/mistral-stream-finish.json"
    ))?;
    let text = "data: {\"choices\":[{\"delta\":{\"content\":\"oracle:\"}}]}\n\n";
    let parts = "data: {\"choices\":[{\"delta\":{\"content\":[{\"type\":\"text\",\"text\":\"array \"},{\"type\":\"text\",\"text\":\"oracle:\"}]}}]}\n\n";
    let stop = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";
    let usage = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2,\"total_tokens\":6}}\n\n";
    for (case, prefix, suffix) in [
        ("stream-mistral-array", parts, stop),
        ("stream-mistral-eof", text, stop),
        ("stream-mistral-usage", text, usage),
        ("stream-mistral-noreason", text, ""),
    ] {
        let (upstream, release, _server) = gated_provider(prefix, suffix, false).await?;
        release.notify_one();
        let response = test_relay(
            AgentProvider::Chat(factory_turn::rig_boundary::ChatProvider::Mistral),
            upstream,
        )
        .await?;
        let bytes = timeout(WAIT, to_bytes(response.into_body(), 64 * 1024)).await??;
        let events = events(&bytes)?;
        let finish = events.last().ok_or("missing finish")?;
        assert_eq!(finish["type"], "finish", "{case}");
        let payload = &finish["payload"];
        assert_eq!(
            json!({"text":payload["output"]["text"],"usage":payload["output"]["usage"],"stepResult":payload["stepResult"]}),
            expected[case],
            "{case}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn openai_eof_after_text_emits_error_not_finish() -> TestResult {
    let (upstream, release, _server) = gated_provider(OPENAI_DELTA, "", false).await?;
    let response = test_relay(WireKind::OpenAi.into(), upstream).await?;
    assert_eq!(response.status(), StatusCode::OK);
    release.notify_one();
    let bytes = timeout(WAIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    let events = events(&bytes)?;
    assert_eq!(
        events.last().ok_or("missing terminal event")?["payload"]["error"]["message"],
        "Invalid streaming response from model provider"
    );
    assert!(events.iter().all(|event| event["type"] != "finish"));
    assert!(bytes.ends_with(DONE.as_bytes()));
    Ok(())
}

#[tokio::test]
async fn openai_eof_before_output_preserves_bad_gateway() -> TestResult {
    check_invalid(WireKind::OpenAi.into(), ": heartbeat\n\n").await
}

#[tokio::test]
async fn mistral_done_without_any_content_or_finish_reason_is_rejected() -> TestResult {
    check_invalid(
        AgentProvider::Chat(factory_turn::rig_boundary::ChatProvider::Mistral),
        "data: [DONE]\n\n",
    )
    .await
}

async fn check_invalid(provider: AgentProvider, prefix: &'static str) -> TestResult {
    let (upstream, release, _server) = gated_provider(prefix, "", false).await?;
    release.notify_one();
    let response = test_relay(provider, upstream).await?;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let bytes = to_bytes(response.into_body(), 1024).await?;
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?,
        json!({"error":"Invalid streaming response from model provider"})
    );
    Ok(())
}
