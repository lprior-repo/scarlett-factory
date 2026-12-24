use super::*;
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use futures_util::StreamExt;
use scarlett_runtime::{
    providers::RigChatProvider,
    turn::controller_chat::{AsyncChatProvider, AsyncChatReply, CancelFlag},
};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn write_scores(dir: &Path) -> TestResult {
    let score = |score: f64, name: &str, creator: &str| json!({"score": score, "effort": "max", "name": name, "creator": creator});
    let scores = json!({
        "updated": chrono::Utc::now().timestamp(),
        "scores": {
            "gpt-6-2-sol": score(53.8, "gpt-6.2-sol", "openai"),
            "qwen4-35b-a3b": score(24.0, "Qwen4 35B A3B Max", "Alibaba"),
        },
    });
    Ok(std::fs::write(
        dir.join("benchmarks.json"),
        scores.to_string(),
    )?)
}

/// A marketplace with one seller that fails the first call.
fn marketplace(calls: Arc<AtomicUsize>) -> Router {
    Router::new()
        .route(
            "/api/markets/gpt-6.2-sol",
            get(|| async {
                Json(json!({
                    "model": "gpt-6.2-sol",
                    "book_as_of": chrono::Utc::now().timestamp_millis(),
                    "offers": [{
                        "provider_id": "s1", "healthy": true, "available": true,
                        "pricing_mode": "per_token",
                        "direct_input_per_1m": 200_000, "direct_output_per_1m": 4_000,
                        "effective_input_per_1m": 20_000, "effective_output_per_1m": 400,
                    }],
                }))
            }),
        )
        .route(
            "/{floor}/v1/chat/completions",
            post(move |headers: HeaderMap, Json(body): Json<Value>| async move {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [("x-si-provider-family", "s1")],
                    )
                        .into_response();
                }
                if headers.get(header::AUTHORIZATION).map(|v| v.as_bytes())
                    != Some(b"Bearer synthetic-key")
                {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                let reply = format!("{} answered", body["model"].as_str().unwrap_or("nothing"));
                let events = [
                    json!({"choices": [{"delta": {"content": reply}}]}),
                    json!({
                        "choices": [{"delta": {}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 2, "total_tokens": 12},
                    }),
                ];
                let body: String = events.map(|event| format!("data: {event}\n\n")).concat();
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    body + "data: [DONE]\n\n",
                )
                    .into_response()
            }),
        )
}

#[tokio::test]
async fn a_rig_turn_gets_a_market_model_and_survives_a_failed_seller() -> TestResult {
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let surplus = format!("http://{}", listener.local_addr()?);
    let market = tokio::spawn(axum::serve(listener, marketplace(Arc::clone(&calls))).into_future());
    let state = tempfile::tempdir()?;
    write_scores(state.path())?;
    let router = Embedded::start(Config {
        listen: "127.0.0.1:0".parse()?,
        state_dir: state.path().to_owned(),
        tuning: Tuning {
            no_local: true,
            surplus,
            ..Tuning::default()
        },
        grace: GRACE,
    })
    .await?;

    let rig = RigChatProvider::scoped_chat(
        &router.base_url(),
        "synthetic-key",
        "resource:test",
        "fleet:ai-deals:auto:test:chat",
    )?;
    let body = json!({
        "model": "auto",
        "messages": [{"role": "user", "content": "hello"}],
        "stream": true,
    });
    let AsyncChatReply::Stream(mut stream) = rig.stream(&body, &CancelFlag::default()).await?
    else {
        return Err("the router refused the turn".into());
    };
    let mut seen = String::new();
    while let Some(chunk) = stream.next().await {
        seen.push_str(&format!("{:?}", chunk?));
    }
    assert!(seen.contains("gpt-6.2-sol answered"), "{seen}");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    drop(stream);
    let url = router.base_url();
    router.shutdown().await?;
    let refused =
        tokio::net::TcpStream::connect(url.trim_start_matches("http://").trim_end_matches("/v1"))
            .await;
    assert!(refused.is_err(), "the router still listens after shutdown");
    market.abort();
    Ok(())
}

fn read<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    |name| {
        vars.iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_owned())
    }
}

#[test]
fn router_is_off_unless_a_listen_address_is_set() {
    let vars = [(URL, "http://127.0.0.1:11001/v1"), (KEY, "key")];
    assert_eq!(settings(read(&vars)), Ok(None));
}

#[test]
fn router_endpoint_is_the_configured_loopback_address() {
    for (listen, endpoint) in [
        ("127.0.0.1:11410", "http://127.0.0.1:11410/v1"),
        ("[::1]:11410", "http://[::1]:11410/v1"),
    ] {
        let vars = [(LISTEN, listen), (KEY, "key"), (URL, endpoint)];
        let found = settings(read(&vars)).expect("valid settings");
        assert_eq!(found.map(|s| s.endpoint()).as_deref(), Some(endpoint));
    }
}

#[test]
fn unusable_router_settings_are_refused() {
    let listen = (LISTEN, "127.0.0.1:11410");
    let cases: [(&[(&str, &str)], &str); 6] = [
        (&[(LISTEN, "0.0.0.0:11410"), (KEY, "key")], "loopback"),
        (&[(LISTEN, "127.0.0.1:0"), (KEY, "key")], "fixed port"),
        (&[(LISTEN, "11410"), (KEY, "key")], "invalid"),
        (&[listen], KEY),
        (&[listen, (KEY, "key"), (LOCAL, "maybe")], LOCAL),
        (
            &[listen, (KEY, "key"), (URL, "http://127.0.0.1:11001/v1")],
            URL,
        ),
    ];
    for (vars, reason) in cases {
        let error = settings(read(vars)).expect_err(reason);
        assert!(error.contains(reason), "{error}");
    }
    let local = settings(read(&[listen, (LOCAL, "true")])).expect("local GPUs need no key");
    assert!(local.is_some_and(|settings| settings.local));
}
