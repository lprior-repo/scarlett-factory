use super::*;
use serde_json::json;

#[tokio::test]
async fn completion_response_format_follows_content_type() -> Result<(), Box<dyn std::error::Error>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for (content_type, body, expected) in [
        ("application/json", r#"{"choices":[{"message":{"content":"ordinary"}}]}"#, "ordinary"),
        ("text/event-stream; charset=utf-8", "data: {\"choices\":[{\"delta\":{\"content\":\"streamed\"}}]}\n\ndata: [DONE]\n\n", "streamed"),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await?;
            let mut request = [0; 1024];
            let _ = socket.read(&mut request).await?;
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            socket.write_all(response.as_bytes()).await
        });
        let response = Client::new().get(format!("http://{address}/")).send().await?;
        let value = read_completion_body(response).await?;
        assert_eq!(completion(value, None)?.0, expected);
        server.await??;
    }
    Ok(())
}

#[test]
fn session_history_uses_consistent_accepted_output() -> Result<(), Box<dyn std::error::Error>> {
    for (text, structured, expected) in [
        ("plain answer", false, "plain answer"),
        ("  { \"answer\" : 1 } ", true, "{\"answer\":1}"),
        ("  \"answer\" ", true, "\"answer\""),
    ] {
        let bytes = encode_output(Ok(text.to_owned()), None, structured, None)?;
        let (end, output) = session_result(&bytes, structured)?;
        assert_eq!(end, session::TurnEnd::Succeeded);
        let history = session::History { turns: vec![session::Turn {
            seq: 1, input: "question".into(), output: output.ok_or("missing output")?,
        }] };
        let messages = session::replay_messages(None, &history, "next question")?;
        assert_eq!(messages[1].content, expected);
    }
    let bytes = encode_output(Ok("synthetic-key".into()), Some("synthetic-key"), false, None)?;
    let (end, output) = session_result(&bytes, false)?;
    assert_eq!(end, session::TurnEnd::Failed);
    assert!(output.is_none());
    Ok(())
}

#[test]
fn only_embedded_router_bases_are_allowed() -> Result<(), Error> {
    for url in [
        "http://example.org/v1",
        "http://127.0.0.1.example.org/v1",
        "http://127.0.0.1@192.0.2.1/v1",
        "http://user:password@127.0.0.1/v1",
        "http://[::]/v1",
        "http://127.0.0.1:0/v1",
        "file:///v1",
        "http://127.0.0.1/v1?next=other",
        "http://127.0.0.1/v1#other",
        "http://127.0.0.1/other",
    ] {
        assert!(endpoint(url).is_err());
    }
    assert_eq!(
        endpoint("http://127.0.0.1:8888")?,
        "http://127.0.0.1:8888/v1"
    );
    assert_eq!(endpoint("http://[::1]/v1/")?, "http://[::1]/v1");
    Ok(())
}

#[test]
fn pending_receipts_never_authorize_a_second_completion() -> Result<(), &'static str> {
    let pending = Receipt {
        request_id: None,
        outcome: None,
    };
    assert!(matches!(pending.recover(), Err(UNCERTAIN)));
    let known = Receipt {
        request_id: Some("req-1".into()),
        outcome: None,
    };
    assert!(matches!(known.recover(), Ok(Recovery::Lookup(id)) if id == "req-1"));
    let saved = Receipt {
        request_id: Some("req-1".into()),
        outcome: Some(encode(Ok("answer".into()), Some("synthetic-key"))?),
    };
    let Recovery::Saved(bytes) = saved.recover()? else {
        return Err("expected saved result");
    };
    let outcome: Outcome = serde_json::from_slice(&bytes).map_err(|_| "invalid outcome")?;
    assert_eq!(outcome.status, Status::Success);
    assert_eq!(*outcome.output, "answer");
    Ok(())
}

#[test]
fn only_matching_completion_content_recovers_a_result() {
    let detail = |id: &str| {
        json!({
            "request_id": id,
            "response": {"choices": [{"message": {"content": "answer"}}]}
        })
    };
    assert_eq!(
        completion(detail("req-1"), Some("req-1"))
            .map(|(text, _)| text)
            .as_deref(),
        Ok("answer")
    );
    assert_eq!(completion(detail("req-2"), Some("req-1")), Err(UNCERTAIN));
    let settled =
        json!({"request_id":"req-1","settlement_group":"settled","buyer_cost_micro":7});
    assert_eq!(completion(settled, Some("req-1")), Err(UNCERTAIN));
}

#[test]
fn invalid_provider_replies_return_errors_instead_of_panicking() {
    for body in [Value::Null, json!([]), json!("bad"), json!(42)] {
        assert_eq!(completion(body.clone(), None), Err("model_response"));
        assert_eq!(completion(body, Some("req-1")), Err(UNCERTAIN));
    }
    for body in [
        json!({"choices": []}),
        json!({"choices": [{"message": {"content": ""}}]}),
        json!({"choices": [{"message": {"content": null}}]}),
    ] {
        assert_eq!(completion(body.clone(), None), Err("model_response"));
        assert_eq!(completion(body, Some("req-1")), Err(UNCERTAIN));
    }
    assert!(prepare(&json!([])).is_err());
}

#[test]
fn fallback_routes_are_bounded_and_one_shot_only() -> Result<(), &'static str> {
    let config = json!({"prompt": "question", "model": "primary", "fallback": ["backup"]});
    let prepared = prepare(&config)?;
    assert_eq!(prepared.fallback, vec!["backup"]);
    let too_many = json!({"prompt": "question", "model": "primary", "fallback": ["a", "b", "c", "d", "e"]});
    assert!(prepare(&too_many).is_err());
    let blank = json!({"prompt": "question", "model": "primary", "fallback": [" "]});
    assert!(prepare(&blank).is_err());
    let session = json!({"prompt": "question", "model": "primary", "fallback": ["backup"], "session": true});
    assert!(prepare(&session).is_err());
    Ok(())
}

#[test]
fn unsupported_capabilities_are_rejected_before_dispatch() {
    for field in ["live_edit", "background_turns"] {
        let config = json!({"prompt": "question", field: true});
        assert!(matches!(prepare(&config), Err("model_capability")));
    }
    let config = json!({
        "session": true,
        "system": "rules",
        "prompt": "first",
        "input": "second"
    });
    let session = prepare(&config);
    let Ok(session) = session else {
        panic!("session config must be accepted");
    };
    assert!(session.messages.is_none());
    assert_eq!(session.input, "first\n\nsecond");
    assert!(prepare(&json!({"session": true})).is_err());
}

#[test]
fn one_shot_body_owns_no_leaked_or_session_messages() {
    let body = body_for(
        "auto",
        vec![Message {
            role: "user",
            content: Cow::Borrowed("question"),
        }],
        false,
        Controls::default(),
    )
    .unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["messages"][0]["content"], "question");
    assert_eq!(value["stream"], false);
    assert!(chat_body(
        "auto",
        vec![session::ReplayMessage {
            role: "user",
            content: "owned".into(),
        }],
        false,
        Controls::default(),
    )
    .is_ok());
}

#[test]
fn response_usage_preserves_reported_counts_and_cost() {
    let usage = response_usage(&json!({
        "model": "reported-model",
        "usage": {
            "prompt_tokens": 23,
            "completion_tokens": 7,
            "prompt_tokens_details": {"cached_tokens": 5, "cache_write_tokens": 7, "long_cache_write_tokens": 2},
            "completion_tokens_details": {"reasoning_tokens": 2},
            "buyer_cost_micro": 0
        }
    }));
    assert_eq!(usage.model.as_deref(), Some("reported-model"));
    assert_eq!(usage.input_tokens, Some(11));
    assert_eq!(usage.output_tokens, Some(5));
    assert_eq!(usage.cached_input_tokens, Some(5));
    assert_eq!(usage.cache_write_tokens, Some(7));
    assert_eq!(usage.long_cache_write_tokens, Some(2));
    assert_eq!(usage.reasoning_tokens, Some(2));
    assert_eq!(usage.cost_microusd, Some(0));
    let missing = response_usage(&json!({"choices": []}));
    assert_eq!(missing.input_tokens, None);
    assert_eq!(missing.cost_microusd, None);
}

#[tokio::test]
async fn cancellation_saves_a_stable_finish_time() -> Result<(), Box<dyn std::error::Error>> {
    let options: sqlx::postgres::PgConnectOptions =
        std::env::var("SCARLETT_PG_TEST_URL")?.parse()?;
    let admin = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone())
        .await?;
    let name = format!("fb15_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options.database(&name))
        .await?;
    crate::flow::owner::install(&pool).await?;
    let key = StepKey {
        run_id: uuid::Uuid::new_v4(),
        execution: 0,
        firing: 1,
        attempt: 0,
    };
    sqlx::query(
        "WITH fixture_shard AS (
             INSERT INTO flow.shard (shard, slot, engine_version) VALUES (900, 0, 990)
             RETURNING shard
         ), fixture_graph AS (
             INSERT INTO flow.graph (digest, source, body)
             VALUES (decode(repeat('ab', 32), 'hex'), 'source', 'body') RETURNING digest
         ), fixture_run AS (
             INSERT INTO flow.run (run_id, shard, project_id, start_key, graph_digest, engine_version)
             SELECT $1, 900, 'project', $1::text, digest, 990 FROM fixture_graph, fixture_shard
             RETURNING run_id
         ), fixture_step AS (
             INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, repeat, body, state, claim_no)
             SELECT $1, 0, 1, 0, 900, 'model', 'check_first', 'body', 'running', 7 FROM fixture_run
             RETURNING run_id
         )
         INSERT INTO flow.model_receipt (run_id, execution, firing, attempt, started_at)
         SELECT $1, 0, 1, 0, clock_timestamp() FROM fixture_step",
    )
    .bind(key.run_id)
    .execute(&pool)
    .await?;
    let model = Model::new("http://127.0.0.1:8888/v1", "local".into(), pool.clone())?;
    model.cancel(key, 7).await?;
    let first: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT finished_at FROM flow.model_receipt
         WHERE run_id=$1 AND execution=0 AND firing=1 AND attempt=0",
    )
    .bind(key.run_id)
    .fetch_one(&pool)
    .await?;
    model.cancel(key, 7).await?;
    let second: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT finished_at FROM flow.model_receipt
         WHERE run_id=$1 AND execution=0 AND firing=1 AND attempt=0",
    )
    .bind(key.run_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(first, second);
    Ok(())
}

#[tokio::test]
async fn local_marker_allows_benign_text_and_ids() -> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect_lazy_with(Default::default());
    let base = "http://127.0.0.1:8888/v1";
    let model = Model::new(base, "local".into(), pool.clone())?;
    assert!(model.valid_id("local-1"));
    assert!(!model.valid_id("sk-synthetic"));
    let bytes = encode(Ok("use localhost".into()), model.loopback_credential())?;
    let outcome: Outcome = serde_json::from_slice(&bytes)?;
    assert_eq!(outcome.status, Status::Success);
    assert_eq!(*outcome.output, "use localhost");

    let bytes = encode(Ok("Bearer synthetic".into()), model.loopback_credential())?;
    let outcome: Outcome = serde_json::from_slice(&bytes)?;
    assert_eq!(outcome.class.as_deref(), Some("secret_result"));
    assert!(outcome.output.is_null());
    assert!(Model::new("http://127.0.0.1.example.org/v1", "local".into(), pool).is_err());
    Ok(())
}

#[tokio::test]
async fn echoed_bearer_is_not_saved() -> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect_lazy_with(Default::default());
    let model = Model::new("http://127.0.0.1:8888/v1", "local-key".into(), pool)?;
    assert!(!model.valid_id("req-local-key"));
    let bytes = encode(Ok("echo local-key".into()), model.loopback_credential())?;
    let outcome: Outcome = serde_json::from_slice(&bytes)?;
    assert_eq!(outcome.class.as_deref(), Some("secret_result"));
    assert!(outcome.output.is_null());
    Ok(())
}

#[tokio::test]
async fn injected_model_transport_controls_dispatch() -> Result<(), Box<dyn std::error::Error>> {
    struct Simulated;
    impl ModelTransport for Simulated {
        fn send(&self, request: reqwest::Request) -> Pin<Box<dyn Future<Output = Result<Response, reqwest::Error>> + Send + '_>> {
            assert_eq!(request.url().path(), "/v1/chat/completions");
            Box::pin(async {
                let response = http::Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(r#"{"choices":[{"message":{"content":"simulated"}}]}"#)
                    .map(Response::from);
                match response {
                    Ok(value) => Ok(value),
                    Err(_) => unreachable!(),
                }
            })
        }
    }
    let pool = PgPool::connect_lazy_with(Default::default());
    let model = Model::new("http://127.0.0.1:8888/v1", "local".into(), pool)?
        .with_transport(Arc::new(Simulated));
    let input = StepInput {
        key: StepKey { run_id: uuid::Uuid::from_u128(7), execution: 1, firing: 1, attempt: 0 },
        job: crate::flow::steps::Job {
            kind: "model".into(), node: "review".into(), config: json!({}),
            inputs: Vec::new(), generation: 0, scope: 0, workspace: None, stage_id: None,
        },
        claim_no: 1,
    };
    let result = model.dispatch(&input, b"{}".to_vec(), "model-test", chrono::Utc::now(), 0)
        .await.map_err(|(class, _)| class)?;
    assert_eq!(result.0, "simulated");
    Ok(())
}

#[tokio::test]
async fn simulated_clock_and_model_complete_engine_run() -> Result<(), Box<dyn std::error::Error>> {
    use crate::flow::owner::{Clock, Owner, policy::StandardPolicy};
    use crate::flow::owner::concurrency::RateLimiter;
    use scarlett_flow::{check::check, engine::{self, Admission, Command, Event, Out, Outcome, Status}, graph::{Graph, Node, NodeId}, ids::FiringId};
    use std::{rc::Rc, sync::atomic::{AtomicU64, Ordering}, time::{Duration, SystemTime}};
    struct SimClock { start: tokio::time::Instant, seconds: AtomicU64 }
    impl Clock for SimClock {
        fn monotonic(&self) -> tokio::time::Instant { self.start + Duration::from_secs(self.seconds.load(Ordering::SeqCst)) }
        fn wall(&self) -> SystemTime { SystemTime::UNIX_EPOCH + Duration::from_secs(self.seconds.load(Ordering::SeqCst)) }
    }
    struct SimTransport;
    impl ModelTransport for SimTransport {
        fn send(&self, _: reqwest::Request) -> Pin<Box<dyn Future<Output = Result<Response, reqwest::Error>> + Send + '_>> {
            Box::pin(async { Ok(Response::from(http::Response::new(r#"{"choices":[{"message":{"content":"simulated answer"}}]}"#))) })
        }
    }
    let clock = Arc::new(SimClock { start: tokio::time::Instant::now(), seconds: AtomicU64::new(0) });
    let pool = PgPool::connect_lazy_with(Default::default());
    let limiter = RateLimiter::new(1, 1, Duration::from_secs(1))?;
    let mut owner = Owner::new(pool.clone(), "owner".into(), "machine".into(), StandardPolicy::default())
        .with_clock(clock.clone()).with_rate_limiter(limiter);
    assert!(owner.check_rate_limit("model"));
    assert!(!owner.check_rate_limit("model"));
    clock.seconds.store(2, Ordering::SeqCst);
    assert!(owner.check_rate_limit("model"));
    let graph = Graph { nodes: vec![Node::new("model")], entries: vec![NodeId::new(0)], ..Graph::default() };
    let checked = check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, _) = engine::apply(engine::start(checked), Event::Started { context: Rc::new(json!({})), entry: Some(NodeId::new(0)), execution: 1, max_executions: 1 }, Out::default());
    let (state, _) = engine::apply(state, Event::Admitted { firing: None, attempt: 0, decision: Admission::Admit }, Out::default());
    let firing = FiringId::new(1);
    let (state, out) = engine::apply(state, Event::Admitted { firing: Some(firing), attempt: 1, decision: Admission::Admit }, Out::default());
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing: id, .. } if *id == firing)));
    let (state, _) = engine::apply(state, Event::StepStarted { firing, attempt: 1 }, Out::default());
    let model = Model::new("http://127.0.0.1:8888/v1", "local".into(), pool)?.with_transport(Arc::new(SimTransport));
    let input = StepInput { key: StepKey { run_id: uuid::Uuid::from_u128(7), execution: 1, firing: 1, attempt: 1 }, job: crate::flow::steps::Job { kind: "model".into(), node: "model".into(), config: json!({}), inputs: Vec::new(), generation: 0, scope: 0, workspace: None, stage_id: None }, claim_no: 1 };
    let (text, _) = model.dispatch(&input, b"{}".to_vec(), "model-test", chrono::DateTime::<chrono::Utc>::from(clock.wall()), 0).await.map_err(|(class, _)| class)?;
    let (state, _) = engine::apply(state, Event::Finished { firing, attempt: 1, outcome: Outcome::new(Status::Success, json!(text)) }, Out::default());
    assert_eq!(state.result_outcome(NodeId::new(0)).map(|result| result.output.as_ref()), Some(&json!("simulated answer")));
    Ok(())
}

#[tokio::test]
async fn model_requests_carry_the_run_identity_on_start_and_resume() -> Result<(), Box<dyn std::error::Error>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().await?;
            let mut request = vec![0; 8192];
            let read = socket.read(&mut request).await?;
            requests.push(String::from_utf8_lossy(&request[..read]).to_ascii_lowercase());
            let body = r#"{"choices":[{"message":{"content":"ok"}}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await?;
        }
        Ok::<_, std::io::Error>(requests)
    });
    let pool = PgPool::connect_lazy_with(Default::default());
    let model = Model::new(&format!("http://{address}/v1"), "token-test".into(), pool)?;
    let run_id = uuid::Uuid::from_u128(0x5eed);
    for claim_no in [1, 2] {
        let input = StepInput {
            key: StepKey { run_id, execution: 1, firing: 1, attempt: 0 },
            job: crate::flow::steps::Job {
                kind: "model".into(),
                node: "review".into(),
                config: json!({}),
                inputs: Vec::new(),
                generation: 0,
                scope: 0,
                workspace: None,
                stage_id: None,
            },
            claim_no,
        };
        let (text, _) = model
            .dispatch(&input, b"{}".to_vec(), "model-test", chrono::Utc::now(), 0)
            .await
            .map_err(|(class, _)| class)?;
        assert_eq!(text, "ok");
    }
    let requests = server.await??;
    let header = format!("x-session-id: {run_id}");
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert!(request.contains(&header));
    }
    Ok(())
}
