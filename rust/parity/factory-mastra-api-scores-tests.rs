use axum::Extension;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use loopback_model_rs::Fixtures;
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::postgres::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;
use uuid::Uuid;

const LOCAL_USER: &str = "local";
const LOCAL_ORG: &str = "local";
const SCORE_ID: &str = "550e8400-e29b-41d4-a716-446655440000";

async fn fixture(db: &ReplayDb) -> Result<(Router, PgPool), Box<dyn Error>> {
    let config = crate::units::factory_stored_judge_runtime::StoredJudgeConfig {
        enabled: false,
        gateway_base: None,
        gateway_api_key: None,
    };
    fixture_with_config(db, config).await
}

async fn fixture_with_config(
    db: &ReplayDb,
    judge_config: crate::units::factory_stored_judge_runtime::StoredJudgeConfig,
) -> Result<(Router, PgPool), Box<dyn Error>> {
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    let (_stop, shutdown) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(pool.clone(), shutdown);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    )
    .layer(Extension(judge_config));
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    Ok((router, pool))
}

async fn send(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost");
    let request = if let Some(body) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))?
    } else {
        builder.body(Body::empty())?
    };
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 4_194_304).await?;
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, value))
}

async fn send_raw(
    router: &Router,
    method: Method,
    uri: &str,
    raw_body: &str,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(raw_body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 4_194_304).await?;
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, value))
}

fn score_body(id: &str, run_id: &str, score: f64, entity_id: &str, entity_type: &str) -> Value {
    json!({"score":{
        "id": id,
        "scorerId": "scorer-1",
        "entityId": entity_id,
        "entityType": entity_type,
        "runId": run_id,
        "score": score,
        "source": "LIVE",
        "input": {"q": "hello"},
        "output": {"ok": true},
        "scorer": {"name": "accuracy"},
        "entity": {"kind": "external"}
    }})
}

async fn insert_score(
    pool: &PgPool,
    id: &str,
    run_id: &str,
    user_id: Option<&str>,
    org_id: Option<&str>,
    score: f64,
    scorer_id: &str,
    entity_id: &str,
    trace_id: Option<&str>,
    span_id: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO mastra_scorers ("id","userId","organizationId","scorerId","entityId","entityType","runId","traceId","spanId",scorer,"preprocessStepResult","extractStepResult","analyzeStepResult",score,reason,metadata,"preprocessPrompt","extractPrompt","generateScorePrompt","generateReasonPrompt","analyzePrompt","reasonPrompt",input,output,"additionalContext","requestContext",entity,source,"resourceId","threadId","projectId","batchId","datasetId","datasetItemId","createdAt","updatedAt","createdAtZ","updatedAtZ")
VALUES ($1,$2,$3,$4,$5,'EXTERNAL',$6,$7,$8,'{"name":"accuracy"}',NULL,NULL,NULL,$9,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,'{}',$10::jsonb,NULL,NULL,'{"kind":"external"}','LIVE',NULL,NULL,NULL,NULL,NULL,NULL,now(),now(),now(),now())"#,
    )
    .bind(id)
    .bind(user_id)
    .bind(org_id)
    .bind(scorer_id)
    .bind(entity_id)
    .bind(run_id)
    .bind(trace_id)
    .bind(span_id)
    .bind(score)
    .bind(sqlx::types::Json(json!({"ok": true})))
    .execute(pool)
    .await?;
    Ok(())
}

const JUDGE_INSTRUCTIONS: &str = "You are a strict answer judge. Score faithfulness.";

async fn seed_definition(
    pool: &PgPool,
    definition_id: &str,
    active_version_id: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO mastra_scorer_definitions (id, status, "activeVersionId", "authorId", "organizationId", metadata, "createdAt", "updatedAt")
VALUES ($1, 'published', $2, 'local', 'local', '{}', now(), now())"#,
    )
    .bind(definition_id)
    .bind(active_version_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn seed_version(
    pool: &PgPool,
    version_id: &str,
    definition_id: &str,
    version_number: i32,
    name: &str,
    description: Option<&str>,
    scorer_type: &str,
    model: Option<Value>,
    instructions: Option<&str>,
    score_range: Option<Value>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO mastra_scorer_definition_versions (id, "scorerDefinitionId", "versionNumber", name, description, type, model, instructions, "scoreRange", "createdAt")
VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb, $8, $9::jsonb, now())"#,
    )
    .bind(version_id)
    .bind(definition_id)
    .bind(version_number)
    .bind(name)
    .bind(description)
    .bind(scorer_type)
    .bind(model.map(|value| value.to_string()))
    .bind(instructions)
    .bind(score_range.map(|value| value.to_string()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_judge_definitions(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mastra_model = json!({"provider": "mastra", "name": "loopback-judge"});
    seed_definition(pool, "judge-live", Some("ver-live-1")).await?;
    seed_version(
        pool,
        "ver-live-1",
        "judge-live",
        1,
        "Loopback Judge",
        None,
        "llm-judge",
        Some(mastra_model.clone()),
        Some(JUDGE_INSTRUCTIONS),
        Some(json!({"min": 0, "max": 1})),
    )
    .await?;
    seed_definition(pool, "judge-custom-desc", Some("ver-custom-1")).await?;
    seed_version(
        pool,
        "ver-custom-1",
        "judge-custom-desc",
        1,
        "Eval Judge",
        Some("Custom judge for eval harness"),
        "llm-judge",
        Some(mastra_model.clone()),
        Some("Judge the evaluation output."),
        None,
    )
    .await?;
    seed_definition(pool, "judge-preset", Some("ver-preset-1")).await?;
    seed_version(
        pool,
        "ver-preset-1",
        "judge-preset",
        1,
        "Toxicity",
        None,
        "toxicity",
        Some(mastra_model.clone()),
        Some("Score toxicity."),
        None,
    )
    .await?;
    seed_definition(pool, "judge-no-instructions", Some("ver-noinstr-1")).await?;
    seed_version(
        pool,
        "ver-noinstr-1",
        "judge-no-instructions",
        1,
        "No Instructions",
        None,
        "llm-judge",
        Some(mastra_model.clone()),
        None,
        None,
    )
    .await?;
    seed_definition(pool, "judge-no-model", Some("ver-nomodel-1")).await?;
    seed_version(
        pool,
        "ver-nomodel-1",
        "judge-no-model",
        1,
        "No Model",
        None,
        "llm-judge",
        None,
        Some("Judge it."),
        None,
    )
    .await?;
    seed_definition(pool, "judge-stale-active", Some("ver-stale-1")).await?;
    seed_version(
        pool,
        "ver-stale-1",
        "judge-stale-active",
        1,
        "Stale Active",
        None,
        "bias",
        Some(mastra_model.clone()),
        Some("Bias check."),
        None,
    )
    .await?;
    seed_version(
        pool,
        "ver-fresh-2",
        "judge-stale-active",
        2,
        "Fresh Draft",
        None,
        "llm-judge",
        Some(mastra_model.clone()),
        Some("Fresh instructions."),
        None,
    )
    .await?;
    seed_definition(pool, "judge-no-credential", Some("ver-nocred-1")).await?;
    seed_version(
        pool,
        "ver-nocred-1",
        "judge-no-credential",
        1,
        "No Credential",
        None,
        "llm-judge",
        Some(json!({"provider": "unknown-judge-provider", "name": "claude-sonnet-4-5"})),
        Some("Judge without credential."),
        None,
    )
    .await?;
    seed_definition(pool, "judge-no-snapshot", None).await?;
    Ok(())
}

#[tokio::test]
async fn generate_scorers_evaluate_stored_judge_and_persist() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let jsonl = r#"{"match":{"model":"mastra/loopback-judge"},"matchContains":{"messages":"You are a strict answer judge"},"times":1,"response":{"kind":"completion","completion":{"id":"chat-judge-1","choices":[{"message":{"content":"{\"score\":0.73,\"reason\":\"Loopback judge: concise greeting.\"}"},"finish_reason":"stop"}],"model":"mastra/loopback-judge"}}}
{"matchContains":{"messages":"Say hello in one word."},"times":1,"response":{"kind":"completion","completion":{"id":"chat-gen-1","choices":[{"message":{"content":"Hello."},"finish_reason":"stop"}],"model":"deepseek-chat"}}}"#;
    let fixtures = Fixtures::from_jsonl(jsonl)?;
    let (addr, _loopback) = loopback_model_rs::spawn(fixtures).await?;
    let judge_config = crate::units::factory_stored_judge_runtime::StoredJudgeConfig {
        enabled: true,
        gateway_base: Some(format!("http://{addr}")),
        gateway_api_key: Some("loopback-judge-key".to_string()),
    };
    let (router, pool) = fixture_with_config(&db, judge_config).await?;
    seed_judge_definitions(&pool).await?;
    let saved_base = std::env::var("DEEPSEEK_BASE_URL").ok();
    let saved_key = std::env::var("DEEPSEEK_API_KEY").ok();
    crate::test_set_env("DEEPSEEK_BASE_URL", format!("http://{addr}/v1"));
    crate::test_set_env("DEEPSEEK_API_KEY", "test-deepseek-key".to_string());

    let post_body = json!({
        "messages":[{"role":"user","content":"Say hello in one word."}],
        "model":"deepseek/deepseek-chat",
        "runId":"run-gen-1",
        "activeTools":[],
        "scorers":{"judge-live":{"scorer":"Loopback Judge"}},
        "returnScorerData":true
    });
    let (status, body) = send(&router, Method::POST, "/api/agents/workflow-builder/generate", Some(post_body)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let scorer_data = body["scorerData"].as_array().ok_or("scorerData missing")?;
    assert_eq!(scorer_data.len(), 1, "{body}");
    assert_eq!(scorer_data[0]["scorerId"], json!("judge-live"), "{body}");
    assert_eq!(scorer_data[0]["score"], json!(0.73), "{body}");
    assert_eq!(scorer_data[0]["reason"], json!("Loopback judge: concise greeting."), "{body}");

    let (status, body) = send(&router, Method::GET, "/api/scores/scorer/judge-live", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let scores = body["scores"].as_array().ok_or("scores array missing")?;
    assert_eq!(scores.len(), 1, "{body}");
    assert_eq!(scores[0]["score"], json!(0.73), "{body}");
    assert_eq!(scores[0]["reason"], json!("Loopback judge: concise greeting."), "{body}");
    assert_eq!(scores[0]["entityId"], json!("workflow-builder"), "{body}");
    assert_eq!(scores[0]["runId"], json!("run-gen-1"), "{body}");
    assert_eq!(scores[0]["source"], json!("LIVE"), "{body}");

    match saved_base {
        Some(value) => crate::test_set_env("DEEPSEEK_BASE_URL", value),
        None => crate::test_remove_env("DEEPSEEK_BASE_URL"),
    }
    match saved_key {
        Some(value) => crate::test_set_env("DEEPSEEK_API_KEY", value),
        None => crate::test_remove_env("DEEPSEEK_API_KEY"),
    }
    Ok(())
}

#[tokio::test]
async fn stored_judge_runtime_hydration_and_evaluation() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let off_config = crate::units::factory_stored_judge_runtime::StoredJudgeConfig {
        enabled: false,
        gateway_base: None,
        gateway_api_key: None,
    };
    let (off_router, pool) = fixture_with_config(&db, off_config).await?;

    let jsonl = r#"{"match":{"model":"mastra/loopback-judge"},"matchContains":{"messages":"You are a strict answer judge"},"times":1,"response":{"kind":"completion","completion":{"choices":[{"message":{"content":"{\"score\":0.87,\"reason\":\"Loopback judge: answer is complete and faithful.\"}"}}]}}}"#;
    let fixtures = Fixtures::from_jsonl(jsonl)?;
    let (addr, _loopback) = loopback_model_rs::spawn(fixtures).await?;
    let on_config = crate::units::factory_stored_judge_runtime::StoredJudgeConfig {
        enabled: true,
        gateway_base: Some(format!("http://{addr}")),
        gateway_api_key: Some("loopback-judge-key".to_string()),
    };
    let (on_router, _on_pool) = fixture_with_config(&db, on_config.clone()).await?;

    seed_judge_definitions(&pool).await?;

    let (status, body) = send(&off_router, Method::GET, "/api/scores/scorers", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({}), "opt-in off must keep the pinned default");
    let (status, body) = send(&off_router, Method::GET, "/api/scores/scorers/judge-live", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, Value::Null, "opt-in off must keep the pinned default");

    let (status, body) = send(&on_router, Method::GET, "/api/scores/scorers", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let live = &body["judge-live"];
    assert_eq!(live["isRegistered"], json!(true), "{body}");
    assert_eq!(live["source"], json!("stored"), "{body}");
    assert_eq!(live["scorer"]["config"]["id"], json!("judge-live"), "{body}");
    assert_eq!(live["scorer"]["config"]["type"], json!("agent"), "{body}");
    assert_eq!(live["scorer"]["config"]["name"], json!("Loopback Judge"), "{body}");
    assert_eq!(
        live["scorer"]["config"]["description"],
        json!("Custom LLM judge scorer: Loopback Judge"),
        "{body}"
    );
    assert_eq!(
        live["scorer"]["config"]["judge"]["instructions"],
        json!(JUDGE_INSTRUCTIONS),
        "{body}"
    );
    assert_eq!(
        live["scorer"]["config"]["judge"]["model"],
        json!({"provider": "mastra", "name": "loopback-judge"}),
        "{body}"
    );
    assert_eq!(
        live["scorer"]["config"]["judge"]["scoreRange"],
        json!({"min": 0.0, "max": 1.0}),
        "{body}"
    );
    assert_eq!(
        body["judge-custom-desc"]["scorer"]["config"]["description"],
        json!("Custom judge for eval harness"),
        "{body}"
    );
    for absent in [
        "judge-preset",
        "judge-no-instructions",
        "judge-no-model",
        "judge-stale-active",
        "judge-no-credential",
        "judge-no-snapshot",
    ] {
        assert_eq!(body[absent], Value::Null, "{absent} must stay off the list: {body}");
    }

    let (status, body) = send(&on_router, Method::GET, "/api/scores/scorers/judge-live", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, live.clone(), "by-id must match the list entry");
    let (status, body) = send(&on_router, Method::GET, "/api/scores/scorers/judge-unknown", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, Value::Null);

    let post_body = json!({"score": {
        "id": SCORE_ID,
        "scorerId": "judge-live",
        "entityId": "entity-judge",
        "entityType": "EXTERNAL",
        "runId": "run-judge",
        "score": 0.1,
        "reason": "Caller reason.",
        "source": "LIVE",
        "input": {"q": "hello"},
        "output": {"ok": true},
        "scorer": {"name": "Loopback Judge"},
        "entity": {"kind": "external"}
    }});
    let (status, body) = send(&on_router, Method::POST, "/api/scores", Some(post_body)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["score"]["score"], json!(0.1), "{body}");
    assert_eq!(body["score"]["reason"], json!("Caller reason."), "{body}");
    assert_eq!(body["score"]["scorerId"], json!("judge-live"), "{body}");
    assert_eq!(
        body["score"]["scorer"]["name"],
        json!("Loopback Judge"),
        "{body}"
    );

    let (status, body) = send(&on_router, Method::GET, "/api/scores/scorer/judge-live", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let scores = body["scores"].as_array().ok_or("scores array missing")?;
    assert_eq!(scores.len(), 1, "{body}");
    assert_eq!(scores[0]["score"], json!(0.1), "{body}");
    assert_eq!(scores[0]["reason"], json!("Caller reason."), "{body}");

    let runtime =
        crate::units::factory_stored_judge_runtime::hydrate(&pool, &on_config).await?;
    let handle = runtime.lookup("judge-live").ok_or("judge-live missing")?;
    let (score, reason) = crate::units::factory_stored_judge_runtime::evaluate(
        handle,
        &on_config,
        Some(r#"{"q": "hello"}"#),
        Some(r#"{"ok": true}"#),
        None,
    )
    .await
    .map_err(|(_, message): (axum::http::StatusCode, String)| -> Box<dyn Error> {
        message.into()
    })?;
    assert_eq!(score, 0.87);
    assert_eq!(reason, "Loopback judge: answer is complete and faithful.");
    Ok(())
}

fn issue_fields(resp: &Value) -> Vec<String> {
    resp["issues"]
        .as_array()
        .unwrap_or_else(|| panic!("issues array missing in {resp}"))
        .iter()
        .map(|issue| issue["field"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[tokio::test]
async fn local_post_persists_and_readback_all_selectors() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let run_id = "run-readback";
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/scores",
        Some(score_body(SCORE_ID, run_id, 91.5, "entity-1", "EXTERNAL")),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["score"]["id"], json!(SCORE_ID));
    assert_eq!(body["score"]["organizationId"], json!(LOCAL_ORG));
    assert_eq!(body["score"]["score"], json!(91.5));

    let row: (Option<String>, Option<String>) =
        sqlx::query_as(r#"SELECT "userId","organizationId" FROM mastra_scorers WHERE "id"=$1"#)
            .bind(SCORE_ID)
            .fetch_one(&pool)
            .await?;
    assert_eq!(row.0.as_deref(), Some(LOCAL_USER));
    assert_eq!(row.1.as_deref(), Some(LOCAL_ORG));

    // The outer registry mounts only POST /api/scores; GET there is 404, not the handler branch.
    let (status, body) = send(&router, Method::GET, "/api/scores", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    for uri in [
        format!("/api/scores/run/{run_id}"),
        "/api/scores/scorer/scorer-1".to_string(),
        "/api/scores/entity/EXTERNAL/entity-1".to_string(),
    ] {
        let (status, body) = send(&router, Method::GET, &uri, None).await?;
        assert_eq!(status, StatusCode::OK, "{uri} -> {body}");
        let scores = body["scores"].as_array().expect("scores array");
        assert_eq!(scores.len(), 1, "{uri} -> {body}");
        assert_eq!(scores[0]["id"], json!(SCORE_ID), "{uri}");
        assert_eq!(scores[0]["organizationId"], json!(LOCAL_ORG), "{uri}");
    }
    Ok(())
}

#[tokio::test]
async fn foreign_and_legacy_rows_are_invisible_and_collisions_do_not_mutate()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    insert_score(
        &pool,
        "foreign-id",
        "run-foreign",
        Some("other-user"),
        Some(LOCAL_ORG),
        10.0,
        "scorer-1",
        "entity-1",
        None,
        None,
    )
    .await?;
    insert_score(
        &pool,
        "legacy-id",
        "run-legacy",
        None,
        Some(LOCAL_ORG),
        20.0,
        "scorer-1",
        "entity-1",
        None,
        None,
    )
    .await?;

    for uri in ["/api/scores/run/run-foreign", "/api/scores/run/run-legacy"] {
        let (status, body) = send(&router, Method::GET, uri, None).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["pagination"]["total"], json!(0), "{uri} -> {body}");
        assert_eq!(body["scores"].as_array().unwrap().len(), 0, "{uri}");
    }

    // Same-key collisions: distinct score values prove the foreign rows are untouched.
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/scores",
        Some(score_body(
            "foreign-id",
            "run-foreign",
            99.0,
            "entity-1",
            "EXTERNAL",
        )),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], json!("Score ID unavailable"));
    let foreign: (Option<String>, f64, String, String) = sqlx::query_as(
        r#"SELECT "userId",score,"runId","entityId" FROM mastra_scorers WHERE "id"='foreign-id'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(foreign.0.as_deref(), Some("other-user"));
    assert_eq!(foreign.1, 10.0);
    assert_eq!(foreign.2, "run-foreign");
    assert_eq!(foreign.3, "entity-1");

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/scores",
        Some(score_body(
            "legacy-id",
            "run-legacy",
            77.0,
            "entity-1",
            "EXTERNAL",
        )),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], json!("Score ID unavailable"));
    let legacy: (Option<String>, f64, String) = sqlx::query_as(
        r#"SELECT "userId",score,"runId" FROM mastra_scorers WHERE "id"='legacy-id'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(legacy.0, None);
    assert_eq!(legacy.1, 20.0);
    assert_eq!(legacy.2, "run-legacy");
    Ok(())
}

#[tokio::test]
async fn compare_excludes_foreign_scores() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    sqlx::query(r#"CREATE TABLE mastra_scorers (id TEXT PRIMARY KEY,"runId" TEXT,"userId" TEXT,"organizationId" TEXT,"scorerId" TEXT,"entityId" TEXT,score DOUBLE PRECISION,"createdAt" TIMESTAMP)"#).execute(&pool).await?;
    sqlx::query(r#"CREATE TABLE mastra_datasets (id TEXT PRIMARY KEY)"#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO mastra_datasets (id) VALUES ('ds-1')"#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"CREATE TABLE mastra_experiments (id TEXT PRIMARY KEY,"datasetVersion" INTEGER)"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(r#"CREATE TABLE mastra_experiment_results ("experimentId" TEXT,"itemId" TEXT,input JSONB,output JSONB,"groundTruth" JSONB,"startedAt" TIMESTAMP,id TEXT)"#).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO mastra_experiments (id,"datasetVersion") VALUES ('exp-local',1),('exp-other',1)"#).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO mastra_experiment_results ("experimentId","itemId",input,output,"groundTruth","startedAt",id) VALUES ('exp-local','item-1','{}','{}',NULL,now(),'res-1'),('exp-other','item-1','{}','{}',NULL,now(),'res-2')"#).execute(&pool).await?;
    // Score entity IDs align with the result item IDs so the compare projection can resolve them.
    sqlx::query(r#"INSERT INTO mastra_scorers ("id","runId","userId","organizationId","scorerId","entityId",score,"createdAt") VALUES
        ('s-local','exp-local','local','local','scorer-1','item-1',91.5,now()),
        ('s-foreign-attempt','exp-local','other-user','local','scorer-1','item-1',12.5,now()),
        ('s-foreign-only','exp-local','other-user','local','scorer-2','item-1',5.0,now())"#).execute(&pool).await?;

    let (_stop, shutdown) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(pool.clone(), shutdown);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/datasets/ds-1/compare",
        Some(json!({"experimentIds":["exp-local","exp-other"]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "{body}");
    assert_eq!(items[0]["itemId"], json!("item-1"), "{body}");
    let results = &items[0]["results"];
    assert_eq!(
        results["exp-local"]["scores"],
        json!({"scorer-1": 91.5}),
        "{body}"
    );
    assert_eq!(results["exp-local"]["output"], json!({}), "{body}");
    // exp-other has a result row for item-1 but no local scores: the shared scorer list fills null.
    assert_eq!(
        results["exp-other"]["scores"],
        json!({"scorer-1": null}),
        "{body}"
    );
    let text = body.to_string();
    assert!(!text.contains("12.5"), "foreign attempt leaked: {text}");
    assert!(
        !text.contains("scorer-2"),
        "foreign-only scorer leaked: {text}"
    );
    Ok(())
}

#[tokio::test]
async fn invalid_requests_return_400() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _pool) = fixture(&db).await?;
    let cases: Vec<(Value, &str)> = vec![
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","score":1,"source":"LIVE","output":1,"scorer":{}}}),
            "entity",
        ),
        (
            json!({"score":{"entityId":"e","runId":"r","score":1,"source":"LIVE","output":1,"scorer":{}}}),
            "scorerId",
        ),
        (
            json!({"score":{"scorerId":"s","runId":"r","score":1,"source":"LIVE","output":1,"scorer":{}}}),
            "entityId",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","score":1,"source":"LIVE","output":1,"scorer":{}}}),
            "runId",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","source":"LIVE","output":1,"scorer":{}}}),
            "score",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","score":1,"output":1,"scorer":{}}}),
            "source",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","score":1,"source":"LIVE","scorer":{}}}),
            "output",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","score":1,"source":"LIVE","output":1}}),
            "scorer",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","score":1,"source":"BOGUS","output":1,"scorer":{}}}),
            "source",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","score":1,"source":"LIVE","output":1,"scorer":[],"entityType":"EXTERNAL"}}),
            "scorer",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","score":1,"source":"LIVE","output":1,"scorer":{},"entityType":"NOPE"}}),
            "entityType",
        ),
    ];
    for (body, field) in cases {
        let (status, resp) = send(&router, Method::POST, "/api/scores", Some(body)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field} -> {resp}");
        assert!(
            issue_fields(&resp).contains(&field.to_string()),
            "{field} missing in {resp}"
        );
    }
    // Pagination validation lives on the mounted run route.
    let (status, resp) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-inv?page=abc",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");
    assert!(issue_fields(&resp).contains(&"page".to_string()), "{resp}");

    let (status, resp) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-inv?page=-1",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");

    let (status, resp) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-inv?page=1.5",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");

    let (status, resp) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-inv?perPage=500",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert_eq!(resp["pagination"]["perPage"], json!(100));

    let (status, resp) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-inv?perPage=0",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert_eq!(resp["pagination"]["perPage"], json!(0));
    Ok(())
}

#[tokio::test]
async fn missing_scorers_table_is_isomorphic_500() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    let (_stop, shutdown) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(pool.clone(), shutdown);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    )
    .layer(Extension(crate::units::factory_stored_judge_runtime::StoredJudgeConfig {
        enabled: false,
        gateway_base: None,
        gateway_api_key: None,
    }));
    let (status, body) = send(&router, Method::GET, "/api/scores/run/run-1", None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"], json!("Internal server error"));
    Ok(())
}

#[tokio::test]
async fn omitted_id_and_input_get_generated_defaults() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;

    let no_id_no_input = json!({"score":{"scorerId":"scorer-gen","entityId":"entity-gen","runId":"run-gen","score":42,"source":"LIVE","output":{"ok":true},"scorer":{"name":"gen"},"entity":{"kind":"external"}}});
    let (status, resp) = send(
        &router,
        Method::POST,
        "/api/scores",
        Some(no_id_no_input.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resp}");
    let generated = resp["score"]["id"].as_str().expect("generated id");
    assert!(
        Uuid::parse_str(generated).is_ok(),
        "id must be a generated UUID: {generated}"
    );
    assert_eq!(
        resp["score"]["input"],
        Value::Null,
        "absent input must respond as JSON null: {resp}"
    );
    let persisted: Value = sqlx::query_scalar(r#"SELECT input FROM mastra_scorers WHERE id=$1"#)
        .bind(generated)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        persisted,
        Value::Null,
        "absent input must persist as JSON null"
    );

    // A second omission must generate a distinct id, not collide on an empty string.
    let (status, resp2) = send(&router, Method::POST, "/api/scores", Some(no_id_no_input)).await?;
    assert_eq!(status, StatusCode::OK, "{resp2}");
    let generated2 = resp2["score"]["id"].as_str().expect("second generated id");
    assert_ne!(generated, generated2, "omitted ids must be unique");

    // An explicit null id is still rejected.
    let null_id = json!({"score":{"id":null,"scorerId":"scorer-gen","entityId":"entity-gen","runId":"run-gen","score":42,"source":"LIVE","output":{"ok":true},"scorer":{"name":"gen"},"entity":{"kind":"external"}}});
    let (status, resp) = send(&router, Method::POST, "/api/scores", Some(null_id)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");
    assert!(issue_fields(&resp).contains(&"id".to_string()), "{resp}");
    Ok(())
}

#[tokio::test]
async fn nonfinite_numbers_and_unrepresentable_strings_are_rejected_without_writes()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;

    let cases: Vec<(String, &str, &str)> = vec![
        (
            r#"{"score":{"id":"nf-1","scorerId":"scorer-1","entityId":"entity-1","runId":"run-nf","source":"LIVE","score":1e400,"output":{"ok":true},"scorer":{"name":"a"},"entity":{"kind":"e"}}}"#.to_string(),
            "score",
            "run-nf",
        ),
        (
            r#"{"score":{"id":"sur-1","scorerId":"scorer-1","entityId":"entity-1","runId":"run-sur-id","source":"LIVE","score":1,"output":{"ok":true},"scorer":{"name":"a"},"entity":{"kind":"e"},"input":"\ud800x"}}"#.to_string(),
            "input",
            "run-sur-id",
        ),
        (
            r#"{"score":{"id":"sur-\ud800-2","scorerId":"scorer-1","entityId":"entity-1","runId":"run-sur-id2","source":"LIVE","score":1,"output":{"ok":true},"scorer":{"name":"a"},"entity":{"kind":"e"}}}"#.to_string(),
            "id",
            "run-sur-id2",
        ),
        (
            r#"{"score":{"id":"nul-1","scorerId":"scorer-1","entityId":"entity-1","runId":"run-nul","source":"LIVE","score":1,"output":{"z":"a\u0000b"},"scorer":{"name":"a"},"entity":{"kind":"e"}}}"#.to_string(),
            "output",
            "run-nul",
        ),
    ];
    for (raw, field, run_id) in cases {
        let (status, resp) = send_raw(&router, Method::POST, "/api/scores", &raw).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field} -> {resp}");
        assert!(
            issue_fields(&resp).contains(&field.to_string()),
            "{field} missing in {resp}"
        );
        let count: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM mastra_scorers WHERE "runId"=$1"#)
                .bind(run_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            count, 0,
            "run {run_id} must have no rows after the {field} rejection"
        );
    }

    // A rejected upsert must leave an existing same-key row untouched.
    sqlx::query(r#"INSERT INTO mastra_scorers (id,"userId","organizationId","scorerId","entityId","entityType","runId",scorer,score,input,output,source,"createdAt","updatedAt") VALUES ('nul-repl','local','local','scorer-1','entity-1','EXTERNAL','run-nul-repl','{}',1.0,'{}','{}','LIVE',now(),now())"#)
        .execute(&pool)
        .await?;
    let raw = r#"{"score":{"id":"nul-repl","scorerId":"scorer-1","entityId":"entity-1","runId":"run-nul-repl","source":"LIVE","score":1,"output":{"z":"a\u0000b"},"scorer":{"name":"a"},"entity":{"kind":"e"}}}"#;
    let (status, resp) = send_raw(&router, Method::POST, "/api/scores", raw).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");
    let row: (f64, Option<String>) =
        sqlx::query_as(r#"SELECT score,"userId" FROM mastra_scorers WHERE id='nul-repl'"#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        row.0, 1.0,
        "existing row must be unchanged by a rejected upsert"
    );
    assert_eq!(row.1.as_deref(), Some(LOCAL_USER));
    Ok(())
}

#[tokio::test]
async fn scorer_route_entity_filters_apply_to_count_and_page() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _pool) = fixture(&db).await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/scores",
        Some(score_body("flt-1", "run-flt", 0.75, "entity-1", "AGENT")),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Type mismatch: the shared predicate must apply entityType to count and page alike.
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/scorer/scorer-1?entityType=TRAJECTORY",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(0), "{body}");
    assert_eq!(body["scores"].as_array().unwrap().len(), 0, "{body}");

    // Both filters matching: only score-alpha's row survives.
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/scorer/scorer-1?entityId=entity-1&entityType=AGENT&page=0&perPage=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(1), "{body}");
    let scores = body["scores"].as_array().expect("scores");
    assert_eq!(scores.len(), 1, "{body}");
    assert_eq!(scores[0]["id"], json!("flt-1"), "{body}");

    // entityId mismatch alone must also empty both count and page.
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/scorer/scorer-1?entityId=entity-other",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(0), "{body}");
    assert_eq!(body["scores"].as_array().unwrap().len(), 0, "{body}");
    Ok(())
}

#[tokio::test]
async fn run_route_count_and_page_stay_consistent_under_concurrent_moves()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    insert_score(
        &pool,
        "race-row",
        "run-race-a",
        Some(LOCAL_USER),
        Some(LOCAL_ORG),
        3.0,
        "scorer-race",
        "entity-race",
        None,
        None,
    )
    .await?;

    // Deterministic move: count and page must agree with the row's location.
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-race-a?page=0&perPage=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(1), "{body}");
    assert_eq!(body["scores"].as_array().unwrap().len(), 1, "{body}");

    sqlx::query(r#"UPDATE mastra_scorers SET "runId"='run-race-b' WHERE id='race-row'"#)
        .execute(&pool)
        .await?;
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-race-a?page=0&perPage=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(0), "{body}");
    assert_eq!(body["scores"].as_array().unwrap().len(), 0, "{body}");
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-race-b?page=0&perPage=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(1), "{body}");

    // Concurrent flipping: every read must see one coherent snapshot, never
    // total=1 with zero rows or total=0 with one row.
    let stop = Arc::new(AtomicBool::new(false));
    let updater_stop = stop.clone();
    let updater_pool = pool.clone();
    let updater = tokio::spawn(async move {
        while !updater_stop.load(Ordering::Relaxed) {
            let _ = sqlx::query(r#"UPDATE mastra_scorers SET "runId" = CASE WHEN "runId"='run-race-a' THEN 'run-race-b' ELSE 'run-race-a' END WHERE id='race-row'"#)
                .execute(&updater_pool)
                .await;
            tokio::task::yield_now().await;
        }
    });

    for iteration in 0..150 {
        let (status, body) = send(
            &router,
            Method::GET,
            "/api/scores/run/run-race-a?page=0&perPage=10",
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "iteration {iteration}: {body}");
        let total = body["pagination"]["total"].as_i64().expect("total");
        let len = body["scores"].as_array().expect("scores").len();
        assert_eq!(
            len as i64, total,
            "inconsistent snapshot at iteration {iteration}: {body}"
        );
        assert_eq!(
            body["pagination"]["hasMore"],
            json!(false),
            "iteration {iteration}: {body}"
        );
    }
    stop.store(true, Ordering::Relaxed);
    updater.await?;

    // After the updater stops, the row lives in exactly one run.
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-race-a?page=0&perPage=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let total_a = body["pagination"]["total"].as_i64().expect("total a");
    let (status, body_b) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-race-b?page=0&perPage=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body_b}");
    let total_b = body_b["pagination"]["total"].as_i64().expect("total b");
    assert_eq!(
        total_a + total_b,
        1,
        "row must live in exactly one run: {body} | {body_b}"
    );
    Ok(())
}

#[tokio::test]
async fn pagination_decodes_and_validates_before_entity_lookup() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _pool) = fixture(&db).await?;

    // Percent-encoded and hexadecimal query values must decode like JavaScript coercion.
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-empty?%70age=+%31+&perPage=0x2",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["page"], json!(1), "{body}");
    assert_eq!(body["pagination"]["perPage"], json!(2), "{body}");
    assert_eq!(body["pagination"]["total"], json!(0), "{body}");

    // Pagination validation must run before the entity lookup, so a bad page
    // yields 400 even for a missing AGENT entity.
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/entity/AGENT/missing-entity?page=bad",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(issue_fields(&body).contains(&"page".to_string()), "{body}");
    Ok(())
}

#[tokio::test]
async fn encoded_entity_ids_round_trip_and_lists_overlay_trace_fields() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;

    // An entity id containing a slash survives the route when percent-encoded.
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/scores",
        Some(score_body("enc-1", "run-slash", 55.0, "a/b", "EXTERNAL")),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/entity/EXTERNAL/a%2Fb",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let scores = body["scores"].as_array().expect("scores");
    assert_eq!(scores.len(), 1, "{body}");
    assert_eq!(scores[0]["id"], json!("enc-1"), "{body}");
    assert_eq!(scores[0]["entityId"], json!("a/b"), "{body}");

    let mut initial = score_body("trace-row", "run-trace", 7.0, "entity-trace", "EXTERNAL");
    initial["score"]["traceId"] = json!("trace-span");
    initial["score"]["spanId"] = json!("original");
    initial["score"]["structuredOutput"] = json!(false);
    let (status, body) = send(&router, Method::POST, "/api/scores", Some(initial.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["score"]["traceId"], json!("trace-span"), "{body}");
    assert_eq!(body["score"]["spanId"], json!("original"), "{body}");
    assert_eq!(body["score"]["structuredOutput"], json!(false), "{body}");

    let (status, body) = send(&router, Method::GET, "/api/scores/run/run-trace", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let scores = body["scores"].as_array().expect("scores");
    assert_eq!(scores.len(), 1, "{body}");
    assert_eq!(scores[0]["traceId"], json!("trace"), "{body}");
    assert_eq!(scores[0]["spanId"], json!("span"), "{body}");

    initial["score"]["structuredOutput"] = json!("false");
    let (status, body) = send(&router, Method::POST, "/api/scores", Some(initial)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(issue_fields(&body), ["structuredOutput"]);

    let retry = score_body("trace-row", "run-trace", 8.0, "entity-trace", "EXTERNAL");
    let (status, body) = send(&router, Method::POST, "/api/scores", Some(retry)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["score"]["score"], json!(8.0), "{body}");
    let (status, body) = send(&router, Method::GET, "/api/scores/run/run-trace", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(1), "{body}");
    let updated = &body["scores"][0];
    assert_eq!(updated["score"], json!(8.0), "{body}");
    assert!(updated.get("traceId").is_none(), "{body}");
    assert!(updated.get("spanId").is_none(), "{body}");
    Ok(())
}
