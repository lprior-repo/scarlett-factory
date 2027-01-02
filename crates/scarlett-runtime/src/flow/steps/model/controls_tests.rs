use super::*;
use serde_json::json;
use std::sync::Mutex;

#[tokio::test]
async fn fallback_dispatch_keeps_model_controls() -> Result<(), Box<dyn std::error::Error>> {
    struct Transport(Mutex<Vec<Value>>);
    impl ModelTransport for Transport {
        fn send(&self, request: reqwest::Request) -> Pin<Box<dyn Future<Output = Result<Response, reqwest::Error>> + Send + '_>> {
            let body = request.body().and_then(|body| body.as_bytes()).and_then(|bytes| serde_json::from_slice(bytes).ok());
            let index = {
                let mut requests = self.0.lock().unwrap();
                requests.push(body.unwrap());
                requests.len()
            };
            Box::pin(async move {
                let response = if index == 1 {
                    reqwest::http::Response::builder().status(503).body("{}")
                } else {
                    reqwest::http::Response::builder().status(200).body(r#"{"choices":[{"message":{"content":"backup answer"}}]}"#)
                };
                Ok(Response::from(response.unwrap()))
            })
        }
    }
    let options: sqlx::postgres::PgConnectOptions = std::env::var("SCARLETT_PG_TEST_URL")?.parse()?;
    let admin = sqlx::postgres::PgPoolOptions::new().max_connections(1).connect_with(options.clone()).await?;
    let name = format!("controls_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {name}")).execute(&admin).await?;
    let pool = sqlx::postgres::PgPoolOptions::new().max_connections(2).connect_with(options.database(&name)).await?;
    crate::flow::owner::install(&pool).await?;
    let key = StepKey { run_id: uuid::Uuid::new_v4(), execution: 0, firing: 1, attempt: 0 };
    sqlx::query(
        "WITH fixture_shard AS (INSERT INTO flow.shard (shard, slot, engine_version) VALUES (900, 0, 990) RETURNING shard),
         fixture_graph AS (INSERT INTO flow.graph (digest, source, body) VALUES (decode(repeat('ab', 32), 'hex'), 'source', 'body') RETURNING digest),
         fixture_run AS (INSERT INTO flow.run (run_id, shard, project_id, start_key, graph_digest, engine_version) SELECT $1, 900, 'project', $1::text, digest, 990 FROM fixture_graph, fixture_shard RETURNING run_id)
         INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, repeat, body, state, claim_no, claim_until)
         SELECT $1, 0, 1, 0, 900, 'model', 'check_first', 'body', 'running', 7, clock_timestamp() + interval '5 minutes' FROM fixture_run"
    ).bind(key.run_id).execute(&pool).await?;
    let transport = Arc::new(Transport(Mutex::new(Vec::new())));
    let model = Model::new("http://127.0.0.1:8888/v1", "local".into(), pool)?.with_transport(transport.clone());
    let input = StepInput {
        key,
        job: crate::flow::steps::Job {
            kind: "model".into(), node: "review".into(),
            config: json!({"model":"primary", "fallback":["backup"], "prompt":"question", "controls":{"reasoning_effort":"high", "speed":"fast"}}),
            inputs: Vec::new(), generation: 0, scope: 0, workspace: None,
        },
        claim_no: 7,
    };
    let outcome: Outcome = serde_json::from_slice(&model.execute(input).await?)?;
    assert_eq!(outcome.status, Status::Success);
    assert_eq!(*outcome.output, "backup answer");
    let requests = transport.0.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["model"], "primary");
    assert_eq!(requests[1]["model"], "backup");
    for request in requests.iter() {
        assert_eq!(request["reasoning_effort"], "high");
        assert_eq!(request["speed"], "fast");
    }
    Ok(())
}
