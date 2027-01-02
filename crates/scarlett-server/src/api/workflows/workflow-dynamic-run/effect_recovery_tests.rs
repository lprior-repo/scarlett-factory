use super::*;
use scarlett_runtime::pg::{
    workflow_owner_leases::{claim_run_ownership, release_run_ownership},
    workflow_snapshot_compat::read_v2_workflow_run_detail,
};

#[tokio::test]
async fn uncertain_foreach_bulk_resume_uses_each_confirmed_result() {
    let id = "bulk-uncertain-effects";
    let run = "bulk-uncertain-effects-run";
    let input = json!([{"content":"first"},{"content":"second"}]);
    let definition = native_tests::workflow(id, json!({}), json!([
        {"type":"foreach","id":"each","opts":{"concurrency":2},"step":{
            "type":"tool","id":"effect","toolId":"chunk-document",
            "outputSchema":{"type":"object","required":["value"],"properties":{"value":{"type":"number"}}}}}
    ]));
    let (_db, storage, workflow) = native_tests::fixture(id, definition, run).await;
    let digest = engine::fingerprint(&workflow).expect("fingerprint");
    let key = journal::RunKey { workflow: id, run, digest: &digest };
    let owner = claim_run_ownership(&storage.pool, run, "original-owner", 60000, false, None).await.expect("claim").record.expect("owner");
    let fence = RunWriteFence { run_id: run, owner_id: &owner.owner_id, generation: owner.generation };
    let pending = json!({"runId":run,"status":"running","steps":{},"stepExecutionPath":[],"input":input});
    let mut header = execution_header(&pending, None, &workflow, Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running',header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4")
        .bind(id).bind(run).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await.expect("running");
    let mut admission = native::admitted(&workflow, &input, &json!({"inputData":input}));
    admission["executionIdentity"] = json!({"kind":"local","org":"local","user":"local","credential":null});
    journal::append(&storage.pool, key, fence, 1, &admission).await.expect("admission");
    journal::append(&storage.pool, key, fence, 2, &json!({"type":"started","index":0,"startedAtMs":1})).await.expect("started");
    for (sequence, path) in [(3, "0/0"), (4, "0/1")] {
        journal::append(&storage.pool, key, fence, sequence, &json!({"type":"progress","index":0,"instancePath":path,"startedAtMs":1,"id":"effect","key":format!("effect@{path}")})).await.expect("effect started");
    }
    release_run_ownership(&storage.pool, run, owner.generation, &owner.owner_id).await.expect("release");
    recovery::recover_one(&storage, id, run).await.expect("recover");
    let before = journal::read(&storage.pool, key).await.expect("journal");
    let scope = StoredScope::new("local", native_tests::PROJECT.parse().expect("project"), "local");
    let request = axum::http::Request::builder().body(axum::body::Body::from(json!({"resumeAll":true,"resumeData":[{"value":1}]}).to_string())).expect("request");
    let response = timetravel::handle(&storage, &scope, id, Some(run), "resume-async", request, &HeaderMap::new()).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(journal::read(&storage.pool, key).await.expect("journal"), before);
    let request = axum::http::Request::builder().body(axum::body::Body::from(json!({"resumeAll":true,"resumeData":[{"value":1},{"value":2}]}).to_string())).expect("request");
    let response = timetravel::handle(&storage, &scope, id, Some(run), "resume-async", request, &HeaderMap::new()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1_048_576).await.expect("body");
    let resumed: Value = serde_json::from_slice(&body).expect("response");
    assert_eq!(resumed["status"], "success");
    assert_eq!(resumed["result"], json!([{"value":1},{"value":2}]));
    let records = journal::read(&storage.pool, key).await.expect("journal");
    for path in ["0/0", "0/1"] {
        assert_eq!(records.iter().filter(|event| event["instancePath"] == path && event["id"] == "effect" && event.get("step").is_none()).count(), 1);
    }
}

#[tokio::test]
async fn interrupted_tools_suspend_without_repeating_unknown_effects() {
    let input = json!({"content":"Recovered passage.","mediaType":"text/plain","maxChunkChars":256});
    let output = json!({"chunks":["Recovered passage."]});
    let effect = json!({"type":"tool","id":"effect","toolId":"chunk-document"});
    let cases = vec![
        (effect.clone(), input.clone(), "0", "effect", output.clone()),
        (json!({"type":"sequence","id":"seq","steps":[effect.clone(),{"type":"sleep","id":"next","duration":0}]}), input.clone(), "0/0", "effect", output.clone()),
        (json!({"type":"branch","id":"branch","predicates":[true],"steps":[effect.clone()]}), input.clone(), "0/0", "effect", output.clone()),
        (json!({"type":"parallel","id":"pair","steps":[effect.clone(),{"type":"sleep","id":"other","duration":0}]}), input.clone(), "0/0", "effect", json!({"effect":output,"other":input})),
        (json!({"type":"foreach","id":"each","opts":{"concurrency":1},"step":effect.clone()}), json!([input]), "0/0", "effect@0/0", json!([output])),
        (json!({"type":"loop","id":"loop","loopType":"dountil","condition":true,"maxIterations":1,"step":effect}), input.clone(), "0/0", "effect@0/0", output.clone()),
    ];
    for (graph, input, path, step_key, expected) in cases {
        let id = "effect-recovery";
        let run = "effect-recovery-run";
        let definition = native_tests::workflow(id, json!({}), json!([graph,{"type":"sleep","id":"next-root","duration":0}]));
        let (_db, storage, workflow) = native_tests::fixture(id, definition, run).await;
        let digest = engine::fingerprint(&workflow).expect("fingerprint");
        let key = journal::RunKey { workflow: id, run, digest: &digest };
        let owner = claim_run_ownership(&storage.pool, run, "original-owner", 60000, false, None).await.expect("claim").record.expect("owner");
        let fence = RunWriteFence { run_id: run, owner_id: &owner.owner_id, generation: owner.generation };
        let pending = json!({"runId":run,"status":"running","steps":{},"stepExecutionPath":[],"input":input});
        let mut header = execution_header(&pending, None, &workflow, Utc::now());
        header["scarlettEngine"] = json!("scarlett-v1");
        header["scarlettDigest"] = json!(&digest);
        sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running',header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4")
            .bind(id).bind(run).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await.expect("running");
        let mut admission = native::admitted(&workflow, &input, &json!({"inputData":input}));
        admission["executionIdentity"] = json!({"kind":"local","org":"local","user":"local","credential":null});
        journal::append(&storage.pool, key, fence, 1, &admission).await.expect("admission");
        journal::append(&storage.pool, key, fence, 2, &json!({"type":"started","index":0,"startedAtMs":1})).await.expect("started");
        journal::append(&storage.pool, key, fence, 3, &json!({"type":"progress","index":0,"instancePath":path,"startedAtMs":1,"id":"effect","key":step_key})).await.expect("effect started");
        release_run_ownership(&storage.pool, run, owner.generation, &owner.owner_id).await.expect("release");
        recovery::recover_one(&storage, id, run).await.expect("recover");
        let detail = read_v2_workflow_run_detail(&storage.pool, id, run).await.expect("detail").expect("run");
        assert_eq!(detail.snapshot["status"], "suspended", "{}", detail.snapshot);
        assert_eq!(detail.snapshot["context"][step_key]["suspendPayload"]["reason"], "effect_outcome_uncertain");
        let records = journal::read(&storage.pool, key).await.expect("journal");
        assert_eq!(records.iter().filter(|event| event["instancePath"] == path && event["id"] == "effect").count(), 1);
        let scope = StoredScope::new("local", native_tests::PROJECT.parse().expect("project"), "local");
        let request = axum::http::Request::builder().body(axum::body::Body::from(json!({"step":step_key,"resumeData":output}).to_string())).expect("request");
        let response = timetravel::handle(&storage, &scope, id, Some(run), "resume-async", request, &HeaderMap::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1_048_576).await.expect("body");
        let resumed: Value = serde_json::from_slice(&body).expect("response");
        assert_eq!(resumed["status"], "success");
        assert_eq!(resumed["result"], expected);
    }
}
