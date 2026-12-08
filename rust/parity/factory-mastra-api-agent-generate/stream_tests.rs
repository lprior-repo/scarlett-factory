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

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn gated_provider(
    prefix: &'static str,
    suffix: &'static str,
    keep_open: bool,
) -> Result<(StreamReply, Arc<Notify>, JoinSet<()>), Box<dyn std::error::Error>> {
    // The split bisects the UTF-8 encoding of `é`, not a Rust string character.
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

async fn check_stream(
    provider: WireKind,
    prefix: &'static str,
    suffix: &'static str,
    id: &str,
) -> TestResult {
    // Given a local HTTP provider pauses after a split UTF-8 delta, and stays
    // open even after its protocol's terminal event.
    let (upstream, release, _server) = gated_provider(prefix, suffix, true).await?;
    // When Scarlett relays the response, it can yield text without releasing the provider gate.
    let response = timeout(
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
            framing: Framing::Sse,
        }),
    )
    .await?;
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

    // Then the terminal event closes the downstream body without waiting for upstream EOF.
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
    assert!(tail.ends_with(DONE.as_bytes()));
    Ok(())
}

#[tokio::test]
async fn openai_releases_text_before_eof() -> TestResult {
    check_stream(WireKind::OpenAi, OPENAI_DELTA, OPENAI_END, "msg_1").await
}

#[tokio::test]
async fn anthropic_releases_text_before_eof() -> TestResult {
    check_stream(
        WireKind::Anthropic,
        ANTHROPIC_DELTA,
        ANTHROPIC_END,
        STABLE_UUID,
    )
    .await
}

#[tokio::test]
async fn openai_eof_after_text_emits_error_not_finish() -> TestResult {
    let (upstream, release, _server) = gated_provider(OPENAI_DELTA, "", false).await?;
    let response = timeout(
        WAIT,
        relay(RelayInput {
            provider: WireKind::OpenAi,
            upstream,
            agent_id: "agent",
            model_id: "model",
            turns: &[],
            headers: &HeaderMap::new(),
            retry: None,
            memory: None,
            framing: Framing::Sse,
        }),
    )
    .await?;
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
    let (upstream, release, _server) = gated_provider(": heartbeat\n\n", "", false).await?;
    release.notify_one();
    let response = timeout(
        WAIT,
        relay(RelayInput {
            provider: WireKind::OpenAi,
            upstream,
            agent_id: "agent",
            model_id: "model",
            turns: &[],
            headers: &HeaderMap::new(),
            retry: None,
            memory: None,
            framing: Framing::Sse,
        }),
    )
    .await?;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let bytes = to_bytes(response.into_body(), 1024).await?;
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?,
        json!({"error":"Invalid streaming response from model provider"})
    );
    Ok(())
}
