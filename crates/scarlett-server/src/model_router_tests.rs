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

const TEST_SCOPE: [&str; 3] = ["org", "project", "approver"];

fn destination_approvals(gateway: &str) -> Result<scarlett_router::approvals::DestinationApprovals, Box<dyn std::error::Error>> {
    use sha2::{Digest, Sha256};
    let records = json!([{
        "credential_sha256": hex::encode(Sha256::digest("synthetic-key")),
        "organization": TEST_SCOPE[0], "project": TEST_SCOPE[1], "principal": TEST_SCOPE[2],
        "gateway": gateway, "sellers": ["s1"],
    }]);
    Ok(scarlett_router::approvals::DestinationApprovals::from_json(&serde_json::to_vec(&records)?)?)
}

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
            "/v1/requests/{id}",
            get(
                |axum::extract::Path(id): axum::extract::Path<String>, headers: HeaderMap| async move {
                    if headers.get(header::AUTHORIZATION).map(|v| v.as_bytes())
                        != Some(b"Bearer synthetic-key")
                    {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    if id != "req-1" {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    Json(json!({
                        "request_id": id,
                        "settlement_group": "settled",
                        "buyer_cost_micro": 7,
                    }))
                    .into_response()
                },
            ),
        )
        .route(
            "/{floor}/v1/chat/completions",
            post(move |headers: HeaderMap, Json(body): Json<Value>| async move {
                let call = calls.fetch_add(1, Ordering::SeqCst);
                let id = format!("req-{call}");
                if call == 0 {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [("x-si-provider-family", "s1"), ("x-request-id", id.as_str())],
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
                        "usage": {"prompt_tokens": 10, "completion_tokens": 2, "total_tokens": 12, "buyer_cost_micro": 7},
                    }),
                ];
                let body: String = events.map(|event| format!("data: {event}\n\n")).concat();
                (
                    [
                        (header::CONTENT_TYPE.as_str(), "text/event-stream"),
                        ("x-request-id", id.as_str()),
                    ],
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
            destination_approvals: destination_approvals(&surplus)?,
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
    )?.with_router_scope(scope_header(TEST_SCOPE)?);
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

#[tokio::test]
async fn a_reply_names_every_request_and_their_records_can_be_read() -> TestResult {
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let surplus = format!("http://{}", listener.local_addr()?);
    let market = tokio::spawn(axum::serve(listener, marketplace(calls)).into_future());
    let state = tempfile::tempdir()?;
    write_scores(state.path())?;
    let router = Embedded::start(Config {
        listen: "127.0.0.1:0".parse()?,
        state_dir: state.path().to_owned(),
        tuning: Tuning {
            no_local: true,
            destination_approvals: destination_approvals(&surplus)?,
            surplus,
            ..Tuning::default()
        },
        grace: GRACE,
    })
    .await?;
    let base = router.base_url();
    let http = rig_reqwest::reqwest::Client::builder().no_proxy().build()?;

    let body = json!({
        "model": "auto",
        "messages": [{"role": "user", "content": "hello"}],
        "stream": true,
    });
    let reply = http
        .post(format!("{base}/chat/completions"))
        .bearer_auth("synthetic-key")
        .header(scarlett_router::approvals::SCOPE_HEADER, scope_header(TEST_SCOPE)?)
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.to_string())
        .send()
        .await?;
    assert_eq!(reply.headers()["x-ai-deals-requests"], "req-0!,req-1");
    assert!(reply.text().await?.contains(r#""buyer_cost_micro":7"#));

    for (id, key, status) in [
        ("req-1", Some("synthetic-key"), 200),
        ("req-0", Some("synthetic-key"), 404),
        ("req-1", Some("other-key"), 401),
        ("req-1", None, 401),
        ("a.b", Some("synthetic-key"), 400),
    ] {
        let mut request = http.get(format!("{base}/requests/{id}"));
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        let reply = request.send().await?;
        assert_eq!(reply.status().as_u16(), status, "{id} {key:?}");
        if status == 200 {
            let record: Value = serde_json::from_str(&reply.text().await?)?;
            assert_eq!(record["request_id"], "req-1");
            assert_eq!(record["buyer_cost_micro"], 7);
        }
    }
    router.shutdown().await?;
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
