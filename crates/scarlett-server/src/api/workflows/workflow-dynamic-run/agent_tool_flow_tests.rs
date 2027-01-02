use super::*;
use axum::{Json, Router, routing::post};
use scarlett_runtime::workflow::replay;

struct Provider(tokio::task::JoinHandle<()>);

impl Drop for Provider {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[tokio::test]
async fn stored_agent_output_is_consumed_by_tool_and_replayed() {
    let id = "agent-tool-flow";
    let run_id = "agent-tool-flow-run";
    let output = json!({"content":"A passage from the agent.","mediaType":"text/plain","maxChunkChars":256});
    let definition = native_tests::workflow(id, json!({}), json!([
        {"id":"compose","type":"agent","agentId":"workflow-writer","outputSchema":{"type":"object","properties":{"content":{"type":"string"},"mediaType":{"type":"string"},"maxChunkChars":{"type":"integer"}},"required":["content","mediaType","maxChunkChars"]}},
        {"id":"chunk","type":"tool","toolId":"chunk-document"}
    ]));
    let (_db, storage, definition) = native_tests::fixture(id, definition, run_id).await;
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await.expect("connection")).await.expect("schema");
    let project = uuid::Uuid::parse_str(native_tests::PROJECT).expect("project");
    sqlx::query(r#"INSERT INTO scarlett_agents (id,status,"activeVersionId","authorId","createdAt","updatedAt",org_id,project_id) VALUES ('workflow-writer','published','workflow-writer-v1','local',now(),now(),'local',$1)"#)
        .bind(project).execute(&storage.pool).await.expect("agent");
    sqlx::query(r#"INSERT INTO scarlett_agent_versions (id,"agentId","versionNumber",name,instructions,model,"createdAt",org_id,project_id) VALUES ('workflow-writer-v1','workflow-writer',1,'Writer','Write the passage',$1,now(),'local',$2)"#)
        .bind(json!({"provider":"openai","name":"gpt-4o-mini"})).bind(project).execute(&storage.pool).await.expect("agent version");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let base = format!("http://{}/v1", listener.local_addr().expect("address"));
    let text = output.to_string();
    let app = Router::new().route("/v1/responses", post(move || {
        let text = text.clone();
        async move { Json(json!({"id":"response","status":"completed","output":[{"type":"message","id":"message","role":"assistant","content":[{"type":"output_text","text":text}]}],"usage":{"input_tokens":3,"output_tokens":4,"total_tokens":7}})) }
    }));
    let _provider = Provider(tokio::spawn(async move { let _ = axum::serve(listener, app).await; }));
    let mut extensions = axum::http::Extensions::new();
    extensions.insert(crate::connection_metadata::loopback());
    extensions.insert(StoredScope::new("local", project, "local"));
    extensions.insert(crate::units::agent_generate::ProviderEndpointOverride { base, key: "fixture-key".to_owned() });
    let mut headers = HeaderMap::new();
    headers.insert("host", axum::http::HeaderValue::from_static("localhost"));
    headers.insert("origin", axum::http::HeaderValue::from_static("http://localhost"));
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = start(&services, MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id, project_id: Some(native_tests::PROJECT) }, &json!({"inputData":{"prompt":"Write a short passage"}}), false).await.expect("run");
    assert_eq!(result["status"], "success", "{result}");
    assert_eq!(result["steps"]["compose"]["output"], output);
    assert_eq!(result["steps"]["chunk"]["input"], output);
    assert_eq!(result["result"], json!({"chunks":["A passage from the agent."]}));
    let digest = engine::fingerprint(&definition).expect("fingerprint");
    let events = journal::read(&storage.pool, journal::RunKey { workflow: id, run: run_id, digest: &digest }).await.expect("journal");
    let restored = replay::inspect(&events).expect("replay");
    assert_eq!(restored["steps"]["compose"]["output"], output);
    assert_eq!(restored["result"], result["result"]);
}

#[tokio::test]
async fn interrupted_agent_restarts_and_feeds_tool() {
    use scarlett_runtime::pg::workflow_owner_leases::{claim_run_ownership, release_run_ownership};
    let id = "agent-restart";
    let run_id = "agent-restart-run";
    let input = json!({"prompt":"Write a short passage"});
    let output = json!({"content":"Restarted passage.","mediaType":"text/plain","maxChunkChars":256});
    let definition = native_tests::workflow(id, json!({}), json!([
        {"id":"sequence","type":"sequence","steps":[
            {"id":"compose","type":"agent","agentId":"workflow-writer","outputSchema":{"type":"object"}},
            {"id":"chunk","type":"tool","toolId":"chunk-document"}
        ]}
    ]));
    let (_db, storage, definition) = native_tests::fixture(id, definition, run_id).await;
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await.expect("connection")).await.expect("schema");
    let project = uuid::Uuid::parse_str(native_tests::PROJECT).expect("project");
    sqlx::query(r#"INSERT INTO scarlett_agents (id,status,"activeVersionId","authorId","createdAt","updatedAt",org_id,project_id) VALUES ('workflow-writer','published','workflow-writer-v1','local',now(),now(),'local',$1)"#)
        .bind(project).execute(&storage.pool).await.expect("agent");
    sqlx::query(r#"INSERT INTO scarlett_agent_versions (id,"agentId","versionNumber",name,instructions,model,"createdAt",org_id,project_id) VALUES ('workflow-writer-v1','workflow-writer',1,'Writer','Write the passage',$1,now(),'local',$2)"#)
        .bind(json!({"provider":"openai","name":"gpt-4o-mini"})).bind(project).execute(&storage.pool).await.expect("version");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let base = format!("http://{}/v1", listener.local_addr().expect("address"));
    let text = output.to_string();
    let app = Router::new().route("/v1/responses", post(move || {
        let text = text.clone();
        async move { Json(json!({"id":"response","status":"completed","output":[{"type":"message","id":"message","role":"assistant","content":[{"type":"output_text","text":text}]}],"usage":{"input_tokens":3,"output_tokens":4,"total_tokens":7}})) }
    }));
    let _provider = Provider(tokio::spawn(async move { let _ = axum::serve(listener, app).await; }));
    let digest = engine::fingerprint(&definition).expect("fingerprint");
    let key = journal::RunKey { workflow: id, run: run_id, digest: &digest };
    let owner = claim_run_ownership(&storage.pool, run_id, "first-owner", 60000, false, None).await.expect("claim").record.expect("owner");
    let fence = RunWriteFence { run_id, owner_id: &owner.owner_id, generation: owner.generation };
    let mut header = execution_header(&json!({"runId":run_id,"status":"running","steps":{},"stepExecutionPath":[],"input":input}), None, &definition, Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running',header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4")
        .bind(id).bind(run_id).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await.expect("running");
    journal::append(&storage.pool, key, fence, 1, &native::admitted(&definition, &input, &json!({"inputData":input}))).await.expect("admission");
    journal::append(&storage.pool, key, fence, 2, &json!({"type":"started","index":0,"startedAtMs":1})).await.expect("started");
    journal::append(&storage.pool, key, fence, 3, &json!({"type":"progress","index":0,"instancePath":"0/0","startedAtMs":1,"id":"compose","key":"compose"})).await.expect("effect started");
    release_run_ownership(&storage.pool, run_id, owner.generation, &owner.owner_id).await.expect("release");
    let mut extensions = axum::http::Extensions::new();
    extensions.insert(crate::connection_metadata::loopback());
    extensions.insert(StoredScope::new("local", project, "local"));
    extensions.insert(crate::units::agent_generate::ProviderEndpointOverride { base, key: "fixture-key".to_owned() });
    let mut headers = HeaderMap::new();
    headers.insert("host", axum::http::HeaderValue::from_static("localhost"));
    headers.insert("origin", axum::http::HeaderValue::from_static("http://localhost"));
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let run = MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id, project_id: Some(native_tests::PROJECT) };
    let result = start(&services, run, &json!({"inputData":input}), true).await.expect("restart");
    assert_eq!(result["status"], "success", "{result}");
    assert_eq!(result["steps"]["chunk"]["input"], output);
    assert_eq!(result["result"], json!({"chunks":["Restarted passage."]}));
    let events = journal::read(&storage.pool, key).await.expect("journal");
    assert_eq!(replay::inspect(&events).expect("replay")["result"], result["result"]);
}
