use super::*;
use scarlett_runtime::flow::steps::model::ModelTransport;
use std::{future::Future, pin::Pin, sync::Mutex};

struct Capture(Mutex<Vec<Value>>);

impl ModelTransport for Capture {
    fn send(&self, request: reqwest::Request) -> Pin<Box<dyn Future<Output = Result<reqwest::Response, reqwest::Error>> + Send + '_>> {
        let body = request.body().and_then(|body| body.as_bytes()).and_then(|bytes| serde_json::from_slice(bytes).ok());
        if let (Some(body), Ok(mut captured)) = (body, self.0.lock()) { captured.push(body); }
        Box::pin(async {
            Ok(reqwest::Response::from(reqwest::http::Response::new(
                r#"{"choices":[{"message":{"content":"{\"ok\":true}"}}]}"#,
            )))
        })
    }
}

#[tokio::test]
async fn authored_skill_commands_preserve_workflow_context_and_output_requirements() -> Test {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ($1, $2)")
        .bind(PROJECT).bind(PRICE * 4).execute(pool).await?;
    let capture = Arc::new(Capture(Mutex::new(Vec::new())));
    let model = Model::new("http://127.0.0.1:8888/v1", "local".into(), pool.clone())?
        .with_transport(capture.clone());
    let worker = Worker { pool: pool.clone(), machine: MACHINE.into(), owner: "skill-worker".into(), model: Some(model), judge: None, publish: None, remote: None };
    let graph = "nodes:\n  prior: {step: noop, config: {result: previous-stage}, next: command}\n  command: {step: model, config: {prompt: '/commit release', skills: {commit: 'Prepare $ARGUMENTS'}, output_format: json, output_schema: {type: object, required: [ok]}}, next: prose}\n  prose: {step: model, config: {prompt: 'Please /commit release', skills: {commit: 'Prepare $ARGUMENTS'}}}\n";
    let run = owner::start_yaml(pool, PROJECT, "skill-command", graph, json!({})).await?;
    let mut owner = driver(pool, run, "skill-owner").await?;
    for _ in 0..32 {
        owner.tick().await?;
        worker.tick("model").await?;
        if owner::inspect(pool, PROJECT, run).await?["status"] == "success" { break; }
    }
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "success");
    let requests = capture.0.lock().map_err(|_| "capture lock")?;
    assert_eq!(requests.len(), 2);
    let prompt = requests[0]["messages"][0]["content"].as_str().ok_or("missing prompt")?;
    let context = prompt.find("previous-stage").ok_or("missing context")?;
    let instruction = prompt.find("Prepare release").ok_or("missing skill")?;
    let contract = prompt.find("Final output must match this JSON schema").ok_or("missing contract")?;
    assert!(context < instruction && instruction < contract);
    assert!(prompt.contains("\"required\":[\"ok\"]"));
    assert_eq!(requests[1]["messages"][0]["content"], "Please /commit release");
    Ok(())
}
