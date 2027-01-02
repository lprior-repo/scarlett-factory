use super::*;
use axum::response::IntoResponse;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

struct Fixture {
    router: Router,
    project: crate::units::ProjectReads,
    base: String,
    provider: JoinHandle<()>,
    blocked: Arc<Notify>,
    restart_calls: Arc<AtomicUsize>,
}

impl Fixture {
    async fn start(db: &ReplayDb) -> TestResult<Self> {
        let (_, pool) = setup(db).await?;
        let mut project = crate::units::agent_controller::test_support::storage_at(&db.url());
        project.pool = pool;
        let blocked = Arc::new(Notify::new());
        let restart_calls = Arc::new(AtomicUsize::new(0));
        let (signal, counter) = (blocked.clone(), restart_calls.clone());
        let app = Router::new().route("/v1/chat/completions", axum::routing::post(
            move |axum::Json(body): axum::Json<Value>| {
                let (signal, counter) = (signal.clone(), counter.clone());
                async move { respond(body, &signal, &counter).await }
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let provider = tokio::spawn(async move { let _ = axum::serve(listener, app).await; });
        let router = crate::units::test_app_with_runtime(project.clone(), dispatch(&project.pool, &base));
        Ok(Self { router, project, base, provider, blocked, restart_calls })
    }

    fn worker(&self) -> Worker {
        let runtime = crate::units::ManagedDatasetRuntime::new(self.project.clone())
            .with_controller(&dispatch(&self.project.pool, &self.base));
        Worker::start_runtime(runtime, None)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) { self.provider.abort(); }
}

fn dispatch(pool: &PgPool, base: &str) -> crate::units::DispatchRuntime {
    crate::units::DispatchRuntime::new(pool.clone(), watch::channel(false).1)
        .with_test_turn_provider(pool.clone(), base.to_owned())
}

async fn respond(body: Value, signal: &Notify, counter: &AtomicUsize) -> axum::response::Response {
    let messages = body["messages"].to_string();
    if body.get("tools").and_then(Value::as_array).is_some_and(|tools| !tools.is_empty()) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if messages.contains("fixture-error") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if messages.contains("fixture-timeout") || (messages.contains("fixture-restart")
        && counter.fetch_add(1, Ordering::SeqCst) == 0)
    {
        signal.notify_one();
        return std::future::pending().await;
    }
    let text = if messages.contains("fixture-context") { "context seen" }
        else if messages.contains("fixture-restart") { "recovered reply" }
        else { "isolated reply" };
    let chunk = json!({"id":"fixture","object":"chat.completion.chunk","model":"synthetic-turn-model",
        "choices":[{"index":0,"delta":{"content":text},"finish_reason":"stop"}]});
    ([("content-type", "text/event-stream")], format!("data: {chunk}\n\ndata: [DONE]\n\n")).into_response()
}

fn body(start: bool, timeout_ms: u64) -> Value {
    json!({"id":"managed","name":"controller trials","targetType":"agent-controller",
        "targetId":"code","start":start,"itemTimeout":timeout_ms,"maxConcurrency":2})
}

fn row<'a>(listed: &'a Value, item: &str) -> TestResult<&'a Value> {
    listed["results"].as_array().into_iter().flatten()
        .find(|row| row["itemId"] == item).ok_or_else(|| format!("missing result for {item}: {listed}").into())
}

async fn foreign(router: &Router, method: Method, path: &str, body: Value) -> TestResult<StatusCode> {
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method).uri(path).header("origin", "http://localhost").header("host", "localhost")
        .header("content-type", "application/json").header("x-scarlett-project", FOREIGN_PROJECT_ID)
        .body(Body::from(body.to_string()))?;
    Ok(router.clone().oneshot(request).await?.status())
}

#[tokio::test]
async fn managed_controller_trials_isolate_provider_failure_and_timeout() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let fixture = Fixture::start(&db).await?;
    let good = add_item(&fixture.router, json!("fixture-success")).await?;
    let failed = add_item(&fixture.router, json!("fixture-error")).await?;
    let slow = add_item(&fixture.router, json!("fixture-timeout")).await?;
    assert_eq!(create_managed(&fixture.router, body(true, 1500)).await?.0, StatusCode::OK);
    let worker = fixture.worker();
    timeout(WAIT, fixture.blocked.notified()).await?;
    wait_for_settlement(&fixture.project.pool, "managed", 3).await?;
    worker.stop().await?;
    let listed = results(&fixture.router).await?;
    let good = row(&listed, &good)?;
    assert_eq!(good["output"]["text"], "isolated reply", "{good}");
    assert!(good["output"]["runId"].as_str().is_some(), "{good}");
    let failed = row(&listed, &failed)?;
    assert!(failed["error"]["message"].as_str().is_some(), "{failed}");
    assert_eq!(failed["output"], Value::Null);
    let slow = row(&listed, &slow)?;
    assert_eq!(slow["error"]["message"], "Controller trial timed out after 1500 ms", "{slow}");
    let record = experiment(&fixture.router).await?;
    assert_eq!(record["succeededCount"], 1);
    assert_eq!(record["failedCount"], 2);
    assert_eq!(foreign(&fixture.router, Method::POST, "/api/datasets/ds/experiments", body(true, 1500)).await?, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn interrupted_controller_trial_is_reclaimed_without_overwriting_completed_results() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let fixture = Fixture::start(&db).await?;
    let good = add_item(&fixture.router, json!("fixture-success")).await?;
    let pending = add_item(&fixture.router, json!("fixture-restart")).await?;
    assert_eq!(create_managed(&fixture.router, body(true, 4000)).await?.0, StatusCode::OK);
    let mut worker = fixture.worker();
    timeout(WAIT, fixture.blocked.notified()).await?;
    wait_for_settlement(&fixture.project.pool, "managed", 1).await?;
    let committed = row(&results(&fixture.router).await?, &good)?.clone();
    let task = worker.task.take().ok_or("missing first worker")?;
    task.abort();
    assert!(timeout(WAIT, task).await?.is_err_and(|error| error.is_cancelled()));
    let pool = &fixture.project.pool;
    let abandoned = sqlx::query(r#"UPDATE scarlett_dataset_run_jobs SET "leaseUntil"=now()-interval '1 second'
        WHERE "experimentId"='managed' AND "itemId"=$1 AND status='running'"#)
        .bind(&pending).execute(pool).await?;
    assert_eq!(abandoned.rows_affected(), 1);
    let replacement = fixture.worker();
    wait_for_settlement(pool, "managed", 2).await?;
    replacement.stop().await?;
    let reopened = crate::units::test_app_with_runtime(fixture.project.clone(), dispatch(pool, &fixture.base));
    let listed = results(&reopened).await?;
    assert_eq!(row(&listed, &good)?, &committed);
    assert_eq!(row(&listed, &pending)?["output"]["text"], "recovered reply");
    assert_eq!(listed["results"].as_array().ok_or("missing results")?.len(), 2);
    assert_eq!(fixture.restart_calls.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn manual_controller_trial_preserves_reply_and_refuses_another_project() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let fixture = Fixture::start(&db).await?;
    let item = add_item(&fixture.router, json!({"prompt":"fixture-success"})).await?;
    assert_eq!(create_managed(&fixture.router, body(false, 1500)).await?.0, StatusCode::OK);
    let path = format!("{EXPERIMENT_PATH}/items/{item}/run");
    let options = json!({"itemTimeout":1500,"requestContext":{"marker":"fixture-context"}});
    assert_eq!(foreign(&fixture.router, Method::POST, &path, options.clone()).await?, StatusCode::NOT_FOUND);
    let (status, response) = path_request(&fixture.router, Method::POST, &path, options).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["result"]["output"]["text"], "context seen", "{response}");
    assert_eq!(response["result"]["targetType"], "agent-controller");
    assert_eq!(row(&results(&fixture.router).await?, &item)?, &response["result"]);
    Ok(())
}
