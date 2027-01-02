use super::*;
use scarlett_runtime::pg::{
    workflow_owner_leases::{claim_run_ownership, release_run_ownership},
    workflow_snapshot_compat::read_v2_workflow_run_detail,
};

#[tokio::test]
async fn existing_run_rejects_a_different_execution_identity() {
    let id = "identity-admission";
    let run_id = "identity-admission-run";
    let definition = native_tests::workflow(id, json!({}), json!([
        {"type":"sleep","id":"wait","duration":0}
    ]));
    let (_db, storage, workflow) = native_tests::fixture(id, definition, run_id).await;
    let digest = engine::fingerprint(&workflow).expect("fingerprint");
    let owner = claim_run_ownership(&storage.pool, run_id, "identity-owner", 60000, false, None)
        .await.expect("claim").record.expect("owner");
    let fence = RunWriteFence { run_id, owner_id: &owner.owner_id, generation: owner.generation };
    let mut header = execution_header(&json!({"runId":run_id,"status":"running","steps":{},"stepExecutionPath":[],"input":{}}), None, &workflow, Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running', header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4")
        .bind(id).bind(run_id).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await.expect("running");
    let mut admission = native::admitted(&workflow, &json!({}), &json!({"inputData":{}}));
    admission["executionIdentity"] = json!({"kind":"local","org":"local","user":"local","credential":null});
    let key = journal::RunKey { workflow: id, run: run_id, digest: &digest };
    journal::append(&storage.pool, key, fence, 1, &admission).await.expect("admission");
    release_run_ownership(&storage.pool, run_id, owner.generation, &owner.owner_id).await.expect("release");
    let headers = axum::http::HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let mounted = MountedRun { pool: &storage.pool, workflow_id: id, workflow: &workflow, run_id, project_id: Some(native_tests::PROJECT) };
    assert!(start(&services, mounted, &json!({"inputData":{}}), true).await.is_err());
    let records = journal::read(&storage.pool, key).await.expect("journal");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0], admission);
}
#[tokio::test]
async fn interrupted_nested_tool_is_not_repeated_after_owner_takeover() {
    let id = "interrupted-tool";
    let run = "interrupted-tool-run";
    let input = json!({"content":"Recovered passage.","mediaType":"text/plain","maxChunkChars":256});
    let workflow = native_tests::workflow(id, json!({}), json!([
        {"type":"sequence","id":"sequence","steps":[
            {"type":"tool","id":"chunk","toolId":"chunk-document"},
            {"type":"sleep","id":"finish","duration":0}
        ]}
    ]));
    let (_db, storage, workflow) = native_tests::fixture(id, workflow, run).await;
    let digest = engine::fingerprint(&workflow).expect("fingerprint");
    let key = journal::RunKey { workflow: id, run, digest: &digest };
    let owner = claim_run_ownership(&storage.pool, run, "original-owner", 60000, false, None)
        .await.expect("claim").record.expect("owner");
    let fence = RunWriteFence { run_id: run, owner_id: &owner.owner_id, generation: owner.generation };
    let mut header = execution_header(&json!({"runId":run,"status":"running","steps":{},"stepExecutionPath":[],"input":input}), None, &workflow, Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running', header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4")
        .bind(id).bind(run).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await.expect("running");
    let body = json!({"inputData":input});
    let mut admission = native::admitted(&workflow, &input, &body);
    admission["executionIdentity"] = json!({"kind":"local","org":"local","user":"local","credential":null});
    journal::append(&storage.pool, key, fence, 1, &admission).await.expect("admission");
    journal::append(&storage.pool, key, fence, 2, &json!({"type":"started","index":0,"startedAtMs":1})).await.expect("started");
    journal::append(&storage.pool, key, fence, 3, &json!({"type":"progress","index":0,"instancePath":"0/0","id":"chunk","key":"chunk","startedAtMs":1})).await.expect("effect started");
    release_run_ownership(&storage.pool, run, owner.generation, &owner.owner_id).await.expect("release");
    recovery::recover_one(&storage, id, run).await.expect("recover");
    let records = journal::read(&storage.pool, key).await.expect("journal");
    let detail = read_v2_workflow_run_detail(&storage.pool, id, run).await.expect("detail").expect("run");
    assert_eq!(detail.snapshot["status"], "suspended");
    assert_eq!(detail.snapshot["context"]["chunk"]["suspendPayload"]["reason"], "effect_outcome_uncertain");
    assert_eq!(records.iter().filter(|event| event["instancePath"] == "0/0" && event["id"] == "chunk").count(), 1);
}

#[tokio::test]
async fn completed_root_mapping_is_journaled_and_recovered() {
    let id = "root-mapping-recovery";
    let run = "root-mapping-recovery-run";
    let workflow = native_tests::workflow(id, json!({}), json!([
        {"type":"mapping","id":"result","mapConfig":"{\"value\":{\"value\":42}}"}
    ]));
    let (_db, storage, workflow) = native_tests::fixture(id, workflow, run).await;
    let digest = engine::fingerprint(&workflow).expect("fingerprint");
    let key = journal::RunKey { workflow: id, run, digest: &digest };
    let owner = claim_run_ownership(&storage.pool, run, "mapping-owner", 60000, false, None)
        .await.expect("claim").record.expect("owner");
    let fence = RunWriteFence { run_id: run, owner_id: &owner.owner_id, generation: owner.generation };
    let pending = json!({"runId":run,"status":"running","steps":{},"stepExecutionPath":[],"input":{}});
    let mut header = execution_header(&pending, None, &workflow, Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running', header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4")
        .bind(id).bind(run).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await.expect("running");
    journal::append(&storage.pool, key, fence, 1, &native::admitted(&workflow, &json!({}), &json!({"inputData":{}}))).await.expect("admission");
    let started = Utc::now().timestamp_millis();
    journal::append(&storage.pool, key, fence, 2, &json!({"type":"started","index":0,"startedAtMs":started})).await.expect("started");
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let mut execution = Execution { replay: None, init_data: json!({}), state: json!({}), request_context: json!({}), step_results: Default::default(), steps: Default::default(), path: Vec::new() };
    let progress = graph::Progress::new(&services, key, fence, &[], 0, 3, StartMode::New);
    assert!(matches!(progress.execute(&mut execution, &workflow["graph"][0], json!({}), "0".into(), started).await, Ok(value) if value == json!({"value":42})));
    let records = journal::read(&storage.pool, key).await.expect("journal");
    assert!(records.iter().any(|event| event["instancePath"] == "0" && event["step"]["output"] == json!({"value":42})));
    release_run_ownership(&storage.pool, run, owner.generation, &owner.owner_id).await.expect("release");
    recovery::recover_one(&storage, id, run).await.expect("recover");
    let detail = read_v2_workflow_run_detail(&storage.pool, id, run).await.expect("detail").expect("run");
    assert_eq!(detail.snapshot["result"], json!({"value":42}));
}

#[tokio::test]
async fn mixed_parallel_recovery_runs_ready_branch_before_deferring_timer() {
    let id = "parallel-recovery-scheduling";
    let run = "parallel-recovery-scheduling-run";
    let workflow = native_tests::workflow(id, json!({}), json!([
        {"type":"parallel","id":"branches","steps":[
            {"type":"mapping","id":"ready","mapConfig":"{\"value\":{\"value\":42}}"},
            {"type":"sleep","id":"wait","duration":60000}
        ]}
    ]));
    let (_db, storage, workflow) = native_tests::fixture(id, workflow, run).await;
    let digest = engine::fingerprint(&workflow).expect("fingerprint");
    let key = journal::RunKey { workflow: id, run, digest: &digest };
    let owner = claim_run_ownership(&storage.pool, run, "seed-owner", 60000, false, None)
        .await.expect("claim").record.expect("owner");
    let fence = RunWriteFence { run_id: run, owner_id: &owner.owner_id, generation: owner.generation };
    let pending = json!({"runId":run,"status":"running","steps":{},"stepExecutionPath":[],"input":{}});
    let mut header = execution_header(&pending, None, &workflow, Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running', header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4")
        .bind(id).bind(run).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await.expect("running");
    journal::append(&storage.pool, key, fence, 1, &native::admitted(&workflow, &json!({}), &json!({"inputData":{}}))).await.expect("admission");
    let started = Utc::now().timestamp_millis();
    journal::append(&storage.pool, key, fence, 2, &json!({"type":"started","index":0,"startedAtMs":started})).await.expect("started");
    release_run_ownership(&storage.pool, run, owner.generation, &owner.owner_id).await.expect("release");
    recovery::recover_one(&storage, id, run).await.expect("recover");
    let records = journal::read(&storage.pool, key).await.expect("journal");
    assert!(records.iter().any(|event| event["id"] == "ready" && event["step"]["output"] == json!({"value":42})));
    let detail = read_v2_workflow_run_detail(&storage.pool, id, run).await.expect("detail").expect("run");
    assert_eq!(detail.snapshot["status"], "running");
}

#[tokio::test]
async fn parallel_timer_recovery_records_finished_branch() {
    let id = "parallel-timer-recovery";
    let run = "parallel-timer-recovery-run";
    let workflow = native_tests::workflow(id, json!({}), json!([
        {"type":"parallel","id":"branches","steps":[
            {"type":"sleep","id":"ready","duration":0},
            {"type":"sleep","id":"wait","duration":60000}
        ]}
    ]));
    let (_db, storage, workflow) = native_tests::fixture(id, workflow, run).await;
    let digest = engine::fingerprint(&workflow).expect("fingerprint");
    let key = journal::RunKey { workflow: id, run, digest: &digest };
    let owner = claim_run_ownership(&storage.pool, run, "seed-owner", 60000, false, None)
        .await.expect("claim").record.expect("owner");
    let fence = RunWriteFence { run_id: run, owner_id: &owner.owner_id, generation: owner.generation };
    let pending = json!({"runId":run,"status":"running","steps":{},"stepExecutionPath":[],"input":{}});
    let mut header = execution_header(&pending, None, &workflow, Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running', header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4")
        .bind(id).bind(run).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await.expect("running");
    journal::append(&storage.pool, key, fence, 1, &native::admitted(&workflow, &json!({}), &json!({"inputData":{}}))).await.expect("admission");
    journal::append(&storage.pool, key, fence, 2, &json!({"type":"started","index":0,"startedAtMs":Utc::now().timestamp_millis()})).await.expect("started");
    release_run_ownership(&storage.pool, run, owner.generation, &owner.owner_id).await.expect("release");
    recovery::recover_one(&storage, id, run).await.expect("recover");
    let records = journal::read(&storage.pool, key).await.expect("journal");
    assert!(records.iter().any(|event| event["id"] == "ready" && event["step"]["status"] == "success"));
    let detail = read_v2_workflow_run_detail(&storage.pool, id, run).await.expect("detail").expect("run");
    assert_eq!(detail.snapshot["status"], "running");
}

#[tokio::test]
async fn nested_parallel_resume_rejects_invalid_answer_and_keeps_finished_branch() {
    let id = "parallel-approval";
    let run = "parallel-approval-run";
    let workflow = native_tests::workflow(id, json!({}), json!([
        {"type":"parallel","id":"branches","steps":[
            {"type":"sequence","id":"review","steps":[
                {"type":"suspend","id":"approval","payload":{"question":"approve"},
                 "resumeSchema":{"type":"object","required":["approved"],"properties":{"approved":{"type":"boolean"}}}}
            ]},
            {"type":"mapping","id":"finished","mapConfig":"{\"value\":{\"value\":17}}"}
        ]}
    ]));
    let (_db, storage, workflow) = native_tests::fixture(id, workflow, run).await;
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = start(&services, MountedRun { pool: &storage.pool, workflow_id: id, workflow: &workflow, run_id: run, project_id: Some(native_tests::PROJECT) }, &json!({"inputData":{}}), false).await.expect("start");
    assert_eq!(result["status"], "suspended");
    assert_eq!(result["steps"]["finished"]["output"], json!({"value":17}));
    let original = result["steps"]["finished"].clone();
    let digest = engine::fingerprint(&workflow).expect("fingerprint");
    let key = journal::RunKey { workflow: id, run, digest: &digest };
    let before = journal::read(&storage.pool, key).await.expect("journal");
    let receipts: Vec<_> = before.iter().filter(|event| event["id"] == "finished").cloned().collect();
    assert!(!receipts.is_empty());
    let scope = StoredScope::new("org", uuid::Uuid::parse_str(native_tests::PROJECT).expect("project"), "test");
    let request = axum::http::Request::builder().body(axum::body::Body::from(json!({"step":"approval","resumeData":{"approved":"yes"}}).to_string())).expect("request");
    let response = timetravel::handle(&storage, &scope, id, Some(run), "resume-async", request, &headers).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let request = axum::http::Request::builder().body(axum::body::Body::from(json!({"step":"approval","resumeData":{"approved":true}}).to_string())).expect("request");
    let response = timetravel::handle(&storage, &scope, id, Some(run), "resume-async", request, &headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1_048_576).await.expect("body");
    let result: Value = serde_json::from_slice(&body).expect("JSON");
    assert_eq!(result["status"], "success");
    assert_eq!(result["result"], json!({"review":{"approved":true},"finished":{"value":17}}));
    assert_eq!(result["steps"]["finished"], original);
    let after = journal::read(&storage.pool, key).await.expect("journal");
    assert_eq!(after.iter().filter(|event| event["id"] == "finished").cloned().collect::<Vec<_>>(), receipts);
}
