use super::*;
use axum::{Json, Router, routing::post};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::{pg::workflow_schema, workflow::replay};
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn agent_step_consumes_previous_output_and_persists_generated_text() -> Result<(), Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    workflow_schema::initialize_public_workflow_schema(&storage.pool).await?;
    crate::units::contract::agent_api::stored_scope::test_support::scope_raw_inserts(&storage.pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_agents (id, status, "activeVersionId", "authorId", visibility, "createdAt", "updatedAt") VALUES ('workflow-test-agent', 'published', 'workflow-test-version', 'local', NULL, now(), now())"#).execute(&storage.pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_agent_versions (id, "agentId", "versionNumber", name, instructions, model, "createdAt") VALUES ('workflow-test-version', 'workflow-test-agent', 1, 'Workflow Agent', 'Answer the prompt.', $1, now())"#).bind(json!({"provider":"openai","name":"gpt-4o-mini"})).execute(&storage.pool).await?;
    let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = seen.clone();
    let app = Router::new().route("/v1/responses", post(move |Json(body): Json<Value>| {
        let captured = captured.clone();
        async move {
            if let Ok(mut requests) = captured.lock() {
                requests.push(body);
            }
            Json(json!({"id":"response-workflow","output":[{"type":"message","id":"message-workflow","role":"assistant","content":[{"type":"output_text","text":"Generated workflow answer."}]}],"status":"completed","usage":{"input_tokens":4,"output_tokens":3,"total_tokens":7}}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let id = "agent-workflow";
    let run_id = "agent-workflow-run";
    let definition = native_tests::workflow(id, json!({}), json!([
        {"id":"prepare","type":"mapping","mapConfig":"{\"prompt\":{\"value\":\"A distinct workflow prompt.\"}}"},
        {"id":"answer","type":"agent","agentId":"workflow-test-agent","outputSchema":null}
    ]));
    sqlx::query(r#"INSERT INTO public.scarlett_workflow_definitions (id, description, metadata, "inputSchema", "outputSchema", "stateSchema", "requestContextSchema", graph, schedule, status, source, "authorId", "createdAt", "updatedAt") VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)"#)
        .bind(id).bind("workflow fixture").bind(&definition["metadata"]).bind(&definition["inputSchema"]).bind(&definition["outputSchema"]).bind(&definition["stateSchema"]).bind(&definition["requestContextSchema"]).bind(&definition["graph"]).bind(&definition["schedule"]).bind("active").bind("test").bind(Option::<String>::None).execute(&storage.pool).await?;
    let project = crate::units::contract::agent_api::stored_scope::test_support::PROJECT.to_string();
    let run = MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id, project_id: Some(&project) };
    crate::units::workflows::persist_prepared_run(run, None).await?;
    let mut extensions = axum::http::Extensions::new();
    extensions.insert(crate::connection_metadata::loopback());
    extensions.insert(crate::units::contract::agent_api::stored_scope::test_support::scope());
    extensions.insert(crate::units::agent_generate::ProviderEndpointOverride { base, key: "fixture-key".into() });
    let mut headers = HeaderMap::new();
    headers.insert("host", axum::http::HeaderValue::from_static("localhost"));
    headers.insert("origin", axum::http::HeaderValue::from_static("http://localhost"));
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = start(&services, run, &json!({"inputData":{"prompt":"not the mapped prompt"}}), false)
        .await
        .map_err(|response| format!("workflow start returned {}", response.status()))?;
    assert_eq!(result["status"], "success");
    assert_eq!(result["steps"]["answer"]["input"], json!({"prompt":"A distinct workflow prompt."}));
    assert_eq!(result["result"], json!({"text":"Generated workflow answer."}));
    {
        let requests = seen.lock().map_err(|_| anyhow::anyhow!("capture lock poisoned"))?;
        assert!(requests.iter().any(|request| request["input"].to_string().contains("A distinct workflow prompt.")));
    }
    let digest = scarlett_core::workflows::engine::fingerprint(&definition)?;
    let records = journal::read(&storage.pool, journal::RunKey { workflow: id, run: run_id, digest: &digest }).await?;
    let persisted = replay::inspect(&records)?;
    assert_eq!(persisted["steps"]["answer"]["output"], json!({"text":"Generated workflow answer."}));
    server.abort();
    Ok(())
}
