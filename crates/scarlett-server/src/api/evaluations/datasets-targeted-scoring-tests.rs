use super::*;
use crate::units::{ScoringRuntime, stored_judge_runtime::StoredJudgeConfig};
use axum::{Extension, Json, extract::State, http::HeaderMap, routing::post};
use tokio::{
    io::AsyncWriteExt,
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::timeout,
};

const LIMIT: Duration = Duration::from_secs(5);
const JUDGE: &str = "targeted-judge";
const NAME: &str = "Targeted output judge";
const INSTRUCTIONS: &str = "Judge the stored output against the original input.";
const MODEL: &str = "fixture-judge";
const REASON: &str = "The stored output matches.";

struct Call {
    request: Value,
    session: String,
    reply: oneshot::Sender<Value>,
}

struct Gateway {
    config: StoredJudgeConfig,
    calls: mpsc::Receiver<Call>,
    server: JoinHandle<()>,
}

impl Gateway {
    async fn start() -> TestResult<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let config = StoredJudgeConfig::gateway(
            &format!("http://{}/v1", listener.local_addr()?),
            "fixture-key",
        )?;
        let (send, calls) = mpsc::channel(8);
        let app = Router::new()
            .route("/v1/chat/completions", post(judge))
            .with_state(send);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            config,
            calls,
            server,
        })
    }

    async fn next(&mut self) -> TestResult<Call> {
        Ok(timeout(LIMIT, self.calls.recv())
            .await?
            .ok_or("loopback judge stopped")?)
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn judge(
    State(send): State<mpsc::Sender<Call>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> Json<Value> {
    assert_eq!(headers["authorization"], "Bearer fixture-key");
    let session = headers["x-ai-deals-session"].to_str().unwrap().to_owned();
    let (reply, wait) = oneshot::channel();
    send.send(Call {
        request,
        session,
        reply,
    })
    .await
    .unwrap();
    Json(wait.await.unwrap_or(Value::Null))
}

fn answer(call: Call, score: f64) {
    call.reply
        .send(json!({"choices":[{"finish_reason":"stop","message":{
            "content":json!({"score":score,"reason":REASON}).to_string()
        }}]}))
        .unwrap();
}

struct Worker {
    stop: watch::Sender<bool>,
    task: JoinHandle<u64>,
}

impl Worker {
    fn start(pool: &PgPool, runtime: ScoringRuntime) -> Self {
        let (stop, shutdown) = watch::channel(false);
        Self {
            stop,
            task: tokio::spawn(runtime.run(pool.clone(), shutdown)),
        }
    }

    async fn stop(mut self) -> TestResult {
        self.stop.send_replace(true);
        timeout(LIMIT, &mut self.task).await??;
        Ok(())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn project_fixture(db: &ReplayDb) -> TestResult<(Router, PgPool)> {
    use crate::units::stored_resources::test_support::mount;

    let (router, pool) = mounted_fixture(db, true).await?;
    let router = mount(&pool, router).await?;
    Ok((router, pool))
}

async fn activate_latest(router: &Router, id: &str) -> TestResult<String> {
    let versions = ok(
        router,
        Method::GET,
        &format!("/api/stored/scorers/{id}/versions?perPage=1"),
        json!({}),
    )
    .await?;
    let latest = versions["versions"][0]["id"]
        .as_str()
        .ok_or("missing latest scorer version id")?;
    let response = ok(
        router,
        Method::POST,
        &format!("/api/stored/scorers/{id}/versions/{latest}/activate"),
        json!({}),
    )
    .await?;
    Ok(response["activeVersionId"]
        .as_str()
        .ok_or("missing active version id")?
        .to_owned())
}

async fn publish_judge(router: &Router) -> TestResult<String> {
    ok(
        router,
        Method::POST,
        "/api/stored/scorers",
        json!({
            "id":JUDGE,"name":NAME,"type":"llm-judge","instructions":INSTRUCTIONS,
            "model":{"provider":"openai","name":MODEL},"scoreRange":{"min":0.1,"max":0.9}
        }),
    )
    .await?;
    activate_latest(router, JUDGE).await
}

async fn setup(db: &ReplayDb, runtime: &ScoringRuntime) -> TestResult<(Router, PgPool, String)> {
    let (router, pool) = project_fixture(db).await?;
    let router = router.layer(Extension(runtime.clone()));
    publish_judge(&router).await?;
    let item = add(
        &router,
        json!({"input":{"phase":"outputStep","messages":[],"text":"fixture answer"}}),
    )
    .await?;
    ok(&router, Method::POST, "/api/datasets/ds/experiments", json!({
        "id":"targeted","start":false,"targetType":"workflow","targetId":TARGET,"scorerIds":[JUDGE]
    })).await?;
    Ok((router, pool, item))
}

#[tokio::test]
async fn managed_workflow_scores_are_durable_and_visible_in_results() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut gateway = Gateway::start().await?;
    let runtime = ScoringRuntime::new(gateway.config.clone());
    let (router, pool, item) = setup(&db, &runtime).await?;
    ok(&router, Method::POST, "/api/datasets/ds/experiments", json!({
        "id":"targeted","start":true,"targetType":"workflow","targetId":TARGET
    })).await?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    storage.pool = pool.clone();
    let (stop, shutdown) = watch::channel(false);
    let task = tokio::spawn(crate::units::ManagedDatasetRuntime::new(storage).run(shutdown));
    await_state(&pool, 0, "pending").await?;
    stop.send_replace(true);
    assert_eq!(timeout(LIMIT, task).await??, 1);
    let worker = Worker::start(&pool, runtime);
    let call = gateway.next().await?;
    assert_eq!(call.request["model"], MODEL);
    answer(call, 0.65);
    await_state(&pool, 0, "completed").await?;
    worker.stop().await?;
    let listed = ok(&router, Method::GET, "/api/datasets/ds/experiments/targeted/results", json!({})).await?;
    assert_eq!(listed["results"][0]["itemId"], item);
    expect_score(&listed["results"][0], 0.65);
    Ok(())
}

#[tokio::test]
async fn builtin_experiment_scores_ground_truth_without_a_gateway() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let runtime = ScoringRuntime::new(StoredJudgeConfig::default());
    let (router, pool) = project_fixture(&db).await?;
    let router = router.layer(Extension(runtime.clone()));
    let item = add(&router, json!({
        "input":{"phase":"outputStep","messages":[],"text":"雪月"},"groundTruth":"雪日"
    })).await?;
    ok(&router, Method::POST, "/api/datasets/ds/experiments", json!({
        "id":"targeted","start":false,"targetType":"workflow","targetId":TARGET,
        "scorerIds":["textual-difference","keyword-coverage"]
    })).await?;
    let worker = Worker::start(&pool, runtime);
    let (status, body) = post_item(&router, &item, 1).await?;
    worker.stop().await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["scores"][0]["score"], 0.5);
    assert_eq!(body["scores"][1]["status"], "not_scorable");
    assert!(body["scores"][1]["score"].is_null());
    let rows: Vec<(String, f64)> = sqlx::query_as(r#"SELECT "scorerId",score FROM scarlett_scorers"#)
        .fetch_all(&pool).await?;
    assert_eq!(rows, [("textual-difference".to_owned(), 0.5)]);
    Ok(())
}

fn post_item(router: &Router, item: &str, attempt: i32) -> JoinHandle<(StatusCode, Value)> {
    post_at(router, item_run(item), attempt)
}

#[tokio::test]
async fn catalogue_judge_sends_the_rubric_and_scores_the_experiment() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut gateway = Gateway::start().await?;
    let runtime = ScoringRuntime::new(gateway.config.clone());
    let (router, pool) = project_fixture(&db).await?;
    let router = router.layer(Extension(runtime.clone()));
    let item = add(&router, json!({"input":{"phase":"outputStep","messages":[],
        "question":"Which season?","text":"Summer, and a digression."}})).await?;
    ok(&router, Method::POST, "/api/datasets/ds/experiments", json!({
        "id":"targeted","start":false,"targetType":"workflow","targetId":TARGET,
        "scorerIds":["answer-relevancy"]
    })).await?;
    let worker = Worker::start(&pool, runtime);
    let pending = post_item(&router, &item, 1);
    let call = gateway.next().await?;
    assert!(call.request["messages"][0]["content"].as_str().is_some_and(|s| s.contains("penalize digressions")));
    assert!(call.request["messages"][1]["content"].as_str().is_some_and(|s| s.contains("Which season?")));
    answer(call, 0.5);
    let (status, body) = pending.await?;
    worker.stop().await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["scores"][0]["score"], 0.5);
    assert_eq!(body["scores"][0]["reason"], REASON);
    Ok(())
}

fn post_at(router: &Router, path: String, attempt: i32) -> JoinHandle<(StatusCode, Value)> {
    let router = router.clone();
    tokio::spawn(async move {
        send(
            &router,
            Method::POST,
            &path,
            &json!({"attempt":attempt}).to_string(),
            None,
        )
        .await
        .unwrap()
    })
}

async fn await_state(pool: &PgPool, attempt: i32, expected: &str) -> TestResult {
    timeout(LIMIT, async {
        loop {
            let status: Option<String> = sqlx::query_scalar(
                "SELECT status FROM scarlett_experiment_scorer_jobs WHERE attempt=$1",
            )
            .bind(attempt)
            .fetch_optional(pool)
            .await?;
            if status.as_deref() == Some(expected) {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(())
}

fn expect_score(value: &Value, score: f64) {
    assert_eq!(
        value["scores"],
        json!([{
            "scorerId":JUDGE,"scorerName":NAME,"score":score,"reason":REASON,"error":null
        }])
    );
}

#[tokio::test]
async fn targeted_scoring_response_and_retry_read_one_committed_score() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut gateway = Gateway::start().await?;
    let runtime = ScoringRuntime::new(gateway.config.clone());
    let (router, pool) = project_fixture(&db).await?;
    let router = router.layer(Extension(runtime.clone()));
    let pin = publish_judge(&router).await?;
    let item = add(&router, json!({"input":{"phase":"outputStep","messages":[],"text":"fixture answer"}})).await?;
    let body = |version: &str| json!({
        "id":"targeted","start":false,"targetType":"workflow","targetId":TARGET,
        "scorerIds":[JUDGE],"scorerVersions":{(JUDGE):version}
    });
    let path = "/api/datasets/ds/experiments";
    let (status, _) = request_project(&router, Method::POST, path, body(&pin), FOREIGN_PROJECT_ID).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(&router, Method::POST, path, &body("unknown-version").to_string(), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    sqlx::raw_sql(
        r#"INSERT INTO scarlett_scorer_definition_versions
           (id,"scorerDefinitionId","versionNumber",name,type,model,instructions,"createdAt")
           VALUES ('targeted-new-version','targeted-judge',2,'Replacement judge','llm-judge',
                   '{"provider":"openai","name":"replacement"}','Use new instructions',now());
           UPDATE scarlett_scorer_definitions SET "activeVersionId"='targeted-new-version'
           WHERE id='targeted-judge'"#,
    )
    .execute(&pool)
    .await?;
    ok(&router, Method::POST, path, body(&pin)).await?;
    let first_worker = Worker::start(&pool, runtime);
    let second_worker = Worker::start(&pool, ScoringRuntime::new(gateway.config.clone()));
    let first = post_item(&router, &item, 3);
    let second = post_item(&router, &item, 3);
    let call = gateway.next().await?;
    assert_eq!(call.request["model"], MODEL);
    assert_eq!(
        call.session,
        call.request["prompt_cache_key"].as_str().unwrap()
    );
    assert_eq!(call.request["messages"][0]["role"], "system");
    assert!(
        call.request["messages"][0]["content"]
            .as_str()
            .unwrap()
            .starts_with(INSTRUCTIONS)
    );
    let user = call.request["messages"][1]["content"].as_str().unwrap();
    let (input, output) = user
        .strip_prefix("Input: ")
        .unwrap()
        .split_once("\nOutput: ")
        .unwrap();
    let input: Value = serde_json::from_str(input)?;
    let output: Value = serde_json::from_str(output)?;
    assert_eq!(
        input,
        json!({"phase":"outputStep","messages":[],"text":"fixture answer"})
    );
    assert_eq!(output[0]["text"], "fixture answer");
    assert!(output[0]["messageList"].is_object());
    answer(call, 0.73);
    let (status, first) = timeout(LIMIT, first).await??;
    assert_eq!(status, StatusCode::OK);
    let (status, second) = timeout(LIMIT, second).await??;
    assert_eq!(status, StatusCode::OK);
    expect_score(&first, 0.73);
    expect_score(&second, 0.73);
    assert_eq!(first["result"]["id"], second["result"]["id"]);
    assert_eq!(first["result"]["attempt"], 3);
    assert_eq!(first["result"]["output"], output[0]);
    let rows: Vec<Value> = sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
               'scorerId',"scorerId",'runId',"runId",'entityId',"entityId",
               'organizationId',"organizationId",'projectId',"projectId",'source',source,'score',score,
               'input',input,'output',output,'entity',entity,'datasetId',"datasetId",
               'datasetItemId',"datasetItemId") FROM scarlett_scorers"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        rows,
        [json!({
            "scorerId":JUDGE,"runId":"targeted","entityId":item,"organizationId":"local",
            "projectId":PROJECT_ID,"source":"EVAL","score":0.73,
            "input":{"phase":"outputStep","messages":[],"text":"fixture answer"},
            "output":output[0],"entity":{"id":TARGET,"attempt":3},
            "datasetId":"ds","datasetItemId":item
        })]
    );
    first_worker.stop().await?;
    second_worker.stop().await?;
    assert!(gateway.calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn targeted_scoring_fallback_republish_uses_admitted_versions_and_rescores_retries()
-> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut gateway = Gateway::start().await?;
    let runtime = ScoringRuntime::new(gateway.config.clone());
    let (router, pool) = project_fixture(&db).await?;
    let router = router.layer(Extension(runtime.clone()));
    ok(
        &router,
        Method::POST,
        "/api/stored/scorers",
        json!({
            "id":JUDGE,"name":NAME,"type":"llm-judge","instructions":INSTRUCTIONS,
            "model":{"provider":"openai","name":MODEL},"scoreRange":{"min":0.1,"max":0.9}
        }),
    )
    .await?;
    let new_model = "republished-judge";
    ok(
        &router,
        Method::PATCH,
        &format!("/api/stored/scorers/{JUDGE}"),
        json!({
            "model":{"provider":"openai","name":new_model},
            "instructions":"Use the republished rubric."
        }),
    )
    .await?;
    let versions = ok(
        &router,
        Method::GET,
        &format!("/api/stored/scorers/{JUDGE}/versions"),
        json!({}),
    )
    .await?;
    let first_version_id = versions["versions"]
        .as_array()
        .and_then(|versions| {
            versions
                .iter()
                .find(|version| version["versionNumber"] == 1)
        })
        .and_then(|version| version["id"].as_str())
        .ok_or("missing initial scorer version id")?;
    let first_version = ok(
        &router,
        Method::POST,
        &format!("/api/stored/scorers/{JUDGE}/versions/{first_version_id}/activate"),
        json!({}),
    )
    .await?["activeVersionId"]
        .as_str()
        .ok_or("missing active scorer version id")?
        .to_owned();
    let dataset = ok(
        &router,
        Method::POST,
        "/api/datasets",
        json!({"name":"fallback","scorerIds":[NAME]}),
    )
    .await?;
    let dataset_id = dataset["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("missing dataset id")?;
    let dataset = format!("/api/datasets/{dataset_id}");
    let dataset_item = ok(
        &router,
        Method::POST,
        &format!("{dataset}/items"),
        json!({
            "input":{"phase":"outputStep","messages":[],"text":"dataset fallback"}
        }),
    )
    .await?;
    let revision_item = add(&router, json!({
        "input":{"phase":"outputStep","messages":[],"text":"revision fallback"},"scorerIds":[JUDGE]
    })).await?;
    create(&router).await?;
    ok(
        &router,
        Method::POST,
        &format!("{dataset}/experiments"),
        json!({
            "id":"fallback-experiment","start":false,"targetType":"workflow","targetId":TARGET
        }),
    )
    .await?;
    let item_id = dataset_item["id"]
        .as_str()
        .ok_or("missing dataset item id")?;
    let dataset_path = format!("{dataset}/experiments/fallback-experiment/items/{item_id}/run");
    let revision_path = item_run(&revision_item);
    let dataset_run = post_at(&router, dataset_path.clone(), 1);
    await_state(&pool, 1, "pending").await?;
    let revision_run = post_at(&router, revision_path.clone(), 2);
    await_state(&pool, 2, "pending").await?;
    expect_admitted_pins(&pool, &first_version).await?;

    let new_version = activate_latest(&router, JUDGE).await?;
    assert_ne!(first_version, new_version);
    let worker = Worker::start(&pool, runtime);
    let mut old_results = Vec::new();
    for request in [dataset_run, revision_run] {
        old_results.push(assert_judged(&mut gateway, request, MODEL, INSTRUCTIONS, 0.31).await?);
    }
    for ((path, attempt), old) in [(dataset_path, 1), (revision_path, 2)]
        .into_iter()
        .zip(old_results)
    {
        let retry = post_at(&router, path, attempt);
        let new = assert_judged(&mut gateway, retry, new_model, "Use the republished rubric.", 0.74).await?;
        assert_eq!(old["id"], new["id"]);
        assert_eq!(old["output"], new["output"]);
    }
    expect_admitted_pins(&pool, &new_version).await?;
    assert_eq!(effects(&pool).await?, (2, 2, 0, 0));
    let scores: Vec<f64> = sqlx::query_scalar("SELECT score FROM scarlett_scorers WHERE \"organizationId\" = $1 AND \"projectId\" = $2 AND \"scorerId\" = $3")
        .bind("local")
        .bind(PROJECT_ID)
        .bind(JUDGE)
        .fetch_all(&pool)
        .await?;
    assert_eq!(scores, [0.74, 0.74]);
    worker.stop().await?;
    Ok(())
}

async fn assert_judged(
    gateway: &mut Gateway,
    request: JoinHandle<(StatusCode, Value)>,
    model: &str,
    rubric: &str,
    score: f64,
) -> TestResult<Value> {
    let call = gateway.next().await?;
    assert_eq!(call.request["model"], model);
    assert!(call.request["messages"].as_array().is_some_and(|messages| {
        messages.iter().any(|message| message["content"].as_str().is_some_and(|text| text.contains(rubric)))
    }));
    answer(call, score);
    let (status, body) = timeout(LIMIT, request).await??;
    assert_eq!(status, StatusCode::OK);
    expect_score(&body, score);
    Ok(body["result"].clone())
}

async fn expect_admitted_pins(pool: &PgPool, version: &str) -> TestResult {
    let specs: Vec<(Value, Value)> = sqlx::query_as(
        r#"SELECT "scorerIds","scorerVersions" FROM scarlett_experiment_scorer_jobs ORDER BY attempt"#,
    ).fetch_all(pool).await?;
    assert_eq!(specs, vec![(json!([JUDGE]), json!({(JUDGE):version})); 2]);
    Ok(())
}

#[tokio::test]
async fn targeted_scoring_rejects_scorer_without_supported_stored_judge() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut gateway = Gateway::start().await?;
    let runtime = ScoringRuntime::new(gateway.config.clone());
    let (router, pool) = project_fixture(&db).await?;
    let router = router.layer(Extension(runtime.clone()));
    publish_judge(&router).await?;
    let preset = "native-preset";
    ok(
        &router,
        Method::POST,
        "/api/stored/scorers",
        json!({
            "id":preset,"name":"Native preset","type":"answer-relevancy"
        }),
    )
    .await?;
    activate_latest(&router, preset).await?;
    let mut items = Vec::new();
    for ids in [json!(["native-only-scorer"]), json!([JUDGE, preset])] {
        items.push(
            add(
                &router,
                json!({
                    "input":{"phase":"outputStep","messages":[]},"scorerIds":ids
                }),
            )
            .await?,
        );
    }
    create(&router).await?;
    let worker = Worker::start(&pool, runtime);
    for item in items {
        assert_eq!(
            timeout(LIMIT, post_item(&router, &item, 1)).await??,
            (
                StatusCode::NOT_IMPLEMENTED,
                json!({"error":"Native targeted experiment scoring is not supported"}),
            )
        );
    }
    assert!(gateway.calls.try_recv().is_err());
    assert_eq!(results(&router).await?["results"], json!([]));
    assert_eq!(effects(&pool).await?, (0, 0, 0, 0));
    let jobs: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_experiment_scorer_jobs")
        .fetch_one(&pool)
        .await?;
    assert_eq!(jobs, 0);
    worker.stop().await?;
    Ok(())
}

#[tokio::test]
async fn targeted_scoring_live_stale_worker_cannot_settle_stolen_lease() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut original_gateway = Gateway::start().await?;
    let mut replacement_gateway = Gateway::start().await?;
    let runtime = ScoringRuntime::new(original_gateway.config.clone());
    let (router, pool, item) = setup(&db, &runtime).await?;
    let reopened = PgPool::connect(&db.url()).await?;
    let original = Worker::start(&pool, runtime);
    let request = post_item(&router, &item, 1);
    let stale = original_gateway.next().await?;
    let expired: String = sqlx::query_scalar(
        r#"UPDATE scarlett_experiment_scorer_jobs SET "leaseUntil"=now()-interval '1 second'
           WHERE attempt=1 RETURNING "claimToken""#,
    )
    .fetch_one(&pool)
    .await?;
    let replacement = Worker::start(
        &reopened,
        ScoringRuntime::new(replacement_gateway.config.clone()),
    );
    let winner = replacement_gateway.next().await?;
    let winner_token: String = sqlx::query_scalar(
        r#"SELECT "claimToken" FROM scarlett_experiment_scorer_jobs WHERE attempt=1"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_ne!(expired, winner_token);

    let followup = post_item(&router, &item, 2);
    await_state(&pool, 2, "pending").await?;
    answer(stale, 0.27);
    let barrier = original_gateway.next().await?;
    let claim: (String, String, Option<Value>) = sqlx::query_as(
        r#"SELECT "claimToken",status,scores FROM scarlett_experiment_scorer_jobs WHERE attempt=1"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(claim, (winner_token, "running".into(), None));
    assert_eq!(effects(&pool).await?, (2, 0, 0, 0));

    answer(winner, 0.64);
    answer(barrier, 0.72);
    for (request, score) in [(request, 0.64), (followup, 0.72)] {
        let (status, body) = timeout(LIMIT, request).await??;
        assert_eq!(status, StatusCode::OK);
        expect_score(&body, score);
    }
    let scores: Vec<f64> = sqlx::query_scalar("SELECT score FROM scarlett_scorers ORDER BY score")
        .fetch_all(&pool)
        .await?;
    assert_eq!(scores, [0.64, 0.72]);
    original.stop().await?;
    replacement.stop().await?;
    Ok(())
}

#[tokio::test]
async fn targeted_scoring_survives_disconnect_and_reclaims_after_worker_death() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut gateway = Gateway::start().await?;
    let runtime = ScoringRuntime::new(gateway.config.clone());
    let (router, pool, item) = setup(&db, &runtime).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let mut server = JoinSet::new();
    let http = router.clone();
    server.spawn(async move { axum::serve(listener, http).await });
    let mut socket = tokio::net::TcpStream::connect(address).await?;
    let body = r#"{"attempt":4}"#;
    let wire = format!(
        "POST {} HTTP/1.1\r\nHost: localhost\r\nOrigin: http://localhost\r\nX-Scarlett-Project: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        item_run(&item),
        PROJECT_ID,
        body.len()
    );
    socket.write_all(wire.as_bytes()).await?;
    await_state(&pool, 4, "pending").await?;
    drop(socket);
    server.shutdown().await;
    let mut worker = Worker::start(&pool, runtime);
    let abandoned = gateway.next().await?;
    await_state(&pool, 4, "running").await?;
    worker.task.abort();
    assert!((&mut worker.task).await.unwrap_err().is_cancelled());
    drop(abandoned);
    sqlx::query(r#"UPDATE scarlett_experiment_scorer_jobs SET "leaseUntil"=now()-interval '1 second' WHERE attempt=4"#)
        .execute(&pool).await?;
    let reopened = PgPool::connect(&db.url()).await?;
    let restarted = Worker::start(&reopened, ScoringRuntime::new(gateway.config.clone()));
    answer(gateway.next().await?, 0.64);
    await_state(&reopened, 4, "completed").await?;
    let rows: Vec<f64> = sqlx::query_scalar("SELECT score FROM scarlett_scorers")
        .fetch_all(&reopened)
        .await?;
    assert_eq!(rows, [0.64]);
    let result = ok(
        &router,
        Method::POST,
        &item_run(&item),
        json!({"attempt":4}),
    )
    .await?;
    expect_score(&result, 0.64);
    restarted.stop().await?;
    assert!(gateway.calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn targeted_scoring_shutdown_releases_claim_and_expires_overdue_work() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut gateway = Gateway::start().await?;
    let runtime = ScoringRuntime::new(gateway.config.clone());
    let (router, pool, item) = setup(&db, &runtime).await?;
    let worker = Worker::start(&pool, runtime);
    let request = post_item(&router, &item, 5);
    let blocked = gateway.next().await?;
    timeout(Duration::from_secs(3), worker.stop()).await??;
    await_state(&pool, 5, "pending").await?;
    drop(blocked);
    sqlx::query(r#"UPDATE scarlett_experiment_scorer_jobs SET "createdAt"=now()-interval '61 seconds' WHERE attempt=5"#)
        .execute(&pool).await?;
    let replacement = Worker::start(&pool, ScoringRuntime::new(gateway.config.clone()));
    let (status, body) = timeout(LIMIT, request).await??;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["scores"],
        json!([{"scorerId":JUDGE,"scorerName":JUDGE,
        "score":null,"reason":null,"error":"Experiment scoring expired"}])
    );
    await_state(&pool, 5, "failed").await?;
    assert_eq!(effects(&pool).await?, (1, 0, 0, 0));
    replacement.stop().await?;
    assert!(gateway.calls.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn targeted_scoring_rejects_out_of_range_reply_without_persisting_a_score() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut gateway = Gateway::start().await?;
    let runtime = ScoringRuntime::new(gateway.config.clone());
    let (router, pool, item) = setup(&db, &runtime).await?;
    let worker = Worker::start(&pool, runtime);
    let request = post_item(&router, &item, 1);
    answer(gateway.next().await?, 0.97);
    let (status, body) = timeout(LIMIT, request).await??;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["scores"],
        json!([{"scorerId":JUDGE,"scorerName":NAME,
        "score":null,"reason":null,"error":"invalid judge score or reason"}])
    );
    assert_eq!(effects(&pool).await?, (1, 0, 0, 0));
    await_state(&pool, 1, "failed").await?;
    worker.stop().await?;
    Ok(())
}

#[tokio::test]
async fn targeted_scoring_purge_removes_committed_scores_and_fences_running_work() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut gateway = Gateway::start().await?;
    let runtime = ScoringRuntime::new(gateway.config.clone());
    let (router, pool, item) = setup(&db, &runtime).await?;
    let worker = Worker::start(&pool, runtime);
    let first = post_item(&router, &item, 1);
    answer(gateway.next().await?, 0.62);
    let (status, body) = timeout(LIMIT, first).await??;
    assert_eq!(status, StatusCode::OK);
    expect_score(&body, 0.62);
    let next = post_item(&router, &item, 2);
    let in_flight = gateway.next().await?;
    ok(
        &router,
        Method::DELETE,
        &format!("/api/datasets/ds/items/{item}/purge"),
        Value::Null,
    )
    .await?;
    answer(in_flight, 0.71);
    assert_eq!(
        timeout(LIMIT, next).await??.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let unrelated = add(
        &router,
        json!({"input":{"phase":"outputStep","messages":[]}}),
    )
    .await?;
    ok(&router, Method::POST, "/api/datasets/ds/experiments", json!({
        "id":"after-purge","start":false,"targetType":"workflow","targetId":TARGET,"scorerIds":[JUDGE]
    })).await?;
    let followup_router = router.clone();
    let followup = tokio::spawn(async move {
        let path = format!("/api/datasets/ds/experiments/after-purge/items/{unrelated}/run");
        send(&followup_router, Method::POST, &path, "{}", None)
            .await
            .unwrap()
    });
    answer(gateway.next().await?, 0.8);
    assert_eq!(timeout(LIMIT, followup).await??.0, StatusCode::OK);
    worker.stop().await?;
    assert_eq!(effects(&pool).await?, (3, 1, 0, 0));
    let runs: Vec<String> = sqlx::query_scalar(r#"SELECT "runId" FROM scarlett_scorers"#)
        .fetch_all(&pool)
        .await?;
    assert_eq!(runs, ["after-purge"]);
    let jobs: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM scarlett_experiment_scorer_jobs WHERE "experimentId"='targeted'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(jobs, 0);
    let redacted = results(&router).await?;
    assert!(!redacted.to_string().contains("fixture answer"));
    Ok(())
}

#[tokio::test]
async fn targeted_scoring_admission_rolls_back_the_processor_result() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let gateway = Gateway::start().await?;
    let runtime = ScoringRuntime::new(gateway.config.clone());
    let (router, pool, item) = setup(&db, &runtime).await?;
    sqlx::raw_sql("DROP TABLE scarlett_experiment_scorer_jobs; DROP INDEX scarlett_experiment_results_scorer_job_fk_idx")
        .execute(&pool).await?;
    crate::units::datasets::ensure_schema(&pool)
        .await
        .map_err(std::io::Error::other)?;
    assert_eq!(results(&router).await?["results"], json!([]));
    sqlx::query("CREATE TRIGGER reject_score_jobs BEFORE INSERT ON scarlett_experiment_scorer_jobs FOR EACH ROW EXECUTE FUNCTION fail_dataset_insert()")
        .execute(&pool).await?;
    assert_eq!(
        send(&router, Method::POST, &item_run(&item), "{}", None).await?,
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error running experiment item"})
        )
    );
    assert_eq!(effects(&pool).await?, (0, 0, 0, 0));
    let jobs: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_experiment_scorer_jobs")
        .fetch_one(&pool)
        .await?;
    assert_eq!(jobs, 0);
    Ok(())
}
