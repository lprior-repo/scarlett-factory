use super::*;
use scarlett_runtime::pg::{
    workflow_owner_leases::{claim_run_ownership, release_run_ownership},
    workflow_snapshot_compat::read_v2_workflow_run_detail,
};

#[tokio::test]
async fn recovered_parent_starts_missing_child_and_reuses_finished_child() {
    let id = "recovery-child-parent";
    let child = "recovery-child-workflow";
    let workflow = native_tests::workflow(id, json!({}), json!([
        {"type":"workflow","id":"child","workflowId":child},
        {"type":"sleep","id":"finish","duration":0}
    ]));
    let (_db, storage, workflow) = native_tests::fixture(id, workflow, "missing-parent").await;
    let child_workflow = native_tests::workflow(child, json!({}), json!([
        {"type":"mapping","id":"value","mapConfig":"{\"value\":{\"value\":42}}"}
    ]));
    sqlx::query("INSERT INTO public.scarlett_workflow_definitions (id, description, metadata, \"inputSchema\", \"outputSchema\", \"stateSchema\", \"requestContextSchema\", graph, schedule, status, source, \"authorId\", \"createdAt\", \"updatedAt\") VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)")
        .bind(child).bind("child").bind(&child_workflow["metadata"]).bind(&child_workflow["inputSchema"])
        .bind(&child_workflow["outputSchema"]).bind(&child_workflow["stateSchema"])
        .bind(&child_workflow["requestContextSchema"]).bind(&child_workflow["graph"])
        .bind(&child_workflow["schedule"]).bind("active").bind("test").bind(Option::<String>::None)
        .execute(&storage.pool).await.expect("child definition");
    let scope = StoredScope::new("local", native_tests::PROJECT.parse().expect("project"), "local");
    let mut extensions = axum::http::Extensions::new();
    extensions.insert(scope.clone());
    let mut headers = HeaderMap::new();
    headers.insert("x-scarlett-project", native_tests::PROJECT.parse().expect("project header"));
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = start(&services, MountedRun { pool: &storage.pool, workflow_id: child, workflow: &child_workflow, run_id: "finished-child", project_id: Some(native_tests::PROJECT) }, &json!({"inputData":{}}), false).await.expect("finished child");
    assert_eq!(result["result"], json!({"value":42}));
    let child_digest = engine::fingerprint(&child_workflow).expect("child digest");
    let finished_key = journal::RunKey { workflow: child, run: "finished-child", digest: &child_digest };
    let before = journal::read(&storage.pool, finished_key).await.expect("finished journal");
    for (parent, child_run) in [("missing-parent", "missing-child"), ("finished-parent", "finished-child")] {
        if parent != "missing-parent" {
            crate::units::workflows::persist_prepared_run(MountedRun { pool: &storage.pool, workflow_id: id, workflow: &workflow, run_id: parent, project_id: Some(native_tests::PROJECT) }, None).await.expect("prepare parent");
        }
        let digest = engine::fingerprint(&workflow).expect("parent digest");
        let key = journal::RunKey { workflow: id, run: parent, digest: &digest };
        let owner = claim_run_ownership(&storage.pool, parent, "parent-owner", 60000, false, None).await.expect("claim").record.expect("owner");
        let fence = RunWriteFence { run_id: parent, owner_id: &owner.owner_id, generation: owner.generation };
        let mut header = execution_header(&json!({"runId":parent,"status":"running","steps":{},"stepExecutionPath":[],"input":{}}), None, &workflow, Utc::now());
        header["scarlettEngine"] = json!("scarlett-v1");
        header["scarlettDigest"] = json!(&digest);
        sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running',header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4")
            .bind(id).bind(parent).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await.expect("running parent");
        let mut admission = native::admitted(&workflow, &json!({}), &json!({"inputData":{}}));
        admission["executionIdentity"] = json!({"kind":"local","org":"local","user":"local","credential":null});
        journal::append(&storage.pool, key, fence, 1, &admission).await.expect("admission");
        journal::append(&storage.pool, key, fence, 2, &json!({"type":"started","index":0,"startedAtMs":1})).await.expect("started");
        journal::append(&storage.pool, key, fence, 3, &json!({"type":"progress","index":0,"instancePath":"0","startedAtMs":1,"id":"child","key":"child","childRunId":child_run})).await.expect("child intent");
        release_run_ownership(&storage.pool, parent, owner.generation, &owner.owner_id).await.expect("release");
        recovery::recover_one(&storage, id, parent).await.expect("recover parent");
        let detail = read_v2_workflow_run_detail(&storage.pool, id, parent).await.expect("read").expect("parent");
        assert_eq!(detail.snapshot["status"], "success");
        assert_eq!(detail.snapshot["result"], json!({"value":42}));
        assert_eq!(detail.snapshot["steps"]["child"]["childRunId"], child_run);
    }
    assert_eq!(journal::read(&storage.pool, finished_key).await.expect("finished journal"), before);
    let missing_key = journal::RunKey { workflow: child, run: "missing-child", digest: &child_digest };
    let records = journal::read(&storage.pool, missing_key).await.expect("new child journal");
    assert_eq!(scarlett_runtime::workflow::replay::inspect(&records).expect("new child replay")["result"], json!({"value":42}));
}

fn effect() -> Value {
    json!({"type":"tool","id":"receipt","toolId":"not-available-after-restart"})
}

async fn restart(entry: Value, input: Value, repeated: bool, outputs: &[Value], expected: Value) {
    restart_with_count(entry, input, repeated, outputs, expected, outputs.len() * 2).await;
}

async fn restart_with_count(entry: Value, input: Value, repeated: bool, outputs: &[Value], expected: Value, event_count: usize) {
    let id = "stored-composite";
    let run = "stored-composite-run";
    let definition = native_tests::workflow(id, json!({}), json!([entry, {"type":"sleep","id":"finish","duration":0}]));
    let (_db, storage, workflow) = native_tests::fixture(id, definition, run).await;
    let digest = engine::fingerprint(&workflow).expect("fingerprint");
    let key = journal::RunKey { workflow: id, run, digest: &digest };
    let owner = claim_run_ownership(&storage.pool, run, "initial-owner", 60000, false, None)
        .await.expect("ownership").record.expect("owner");
    let fence = RunWriteFence { run_id: run, owner_id: &owner.owner_id, generation: owner.generation };
    let pending = json!({"runId":run,"status":"running","steps":{},"stepExecutionPath":[],"input":input});
    let mut header = execution_header(&pending, None, &workflow, chrono::Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running',header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4")
        .bind(id).bind(run).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await.expect("running");
    let admission = native::admitted(&workflow, &input, &json!({"inputData":input}));
    journal::append(&storage.pool, key, fence, 1, &admission).await.expect("admitted");
    journal::append(&storage.pool, key, fence, 2, &json!({"type":"started","index":0,"startedAtMs":1})).await.expect("started");
    for (iteration, output) in outputs.iter().enumerate() {
        let path = format!("0/{iteration}");
        let name = if repeated { format!("receipt@{path}") } else { "receipt".to_owned() };
        let mut event = json!({"type":"progress","index":0,"instancePath":path,"id":"receipt","key":name,"startedAtMs":1});
        let sequence = 3 + 2 * iteration as i32;
        journal::append(&storage.pool, key, fence, sequence, &event).await.expect("claimed effect");
        event["step"] = json!({"status":"success","input":input,"output":output,"startedAt":1,"endedAt":2,"instancePath":path});
        journal::append(&storage.pool, key, fence, sequence + 1, &event).await.expect("effect receipt");
    }
    release_run_ownership(&storage.pool, run, owner.generation, &owner.owner_id).await.expect("release");
    recovery::recover_one(&storage, id, run).await.expect("recover");
    let detail = read_v2_workflow_run_detail(&storage.pool, id, run).await.expect("read run").expect("stored run");
    assert_eq!(detail.snapshot["status"], "success");
    assert_eq!(detail.snapshot["result"], expected);
    let records = journal::read(&storage.pool, key).await.expect("stored events");
    assert_eq!(records.iter().filter(|event| event["id"] == "receipt").count(), event_count);
    assert_eq!(scarlett_runtime::workflow::replay::inspect(&records).expect("replay")["result"], expected);
}

#[tokio::test]
async fn sequence_restarts_after_committed_tool() {
    restart(json!({"type":"sequence","steps":[effect(),{"type":"sleep","id":"next","duration":0}]}), json!({}), false, &[json!(7)], json!(7)).await;
}

#[tokio::test]
async fn parallel_restarts_only_unfinished_branches() {
    restart(json!({"type":"parallel","steps":[effect(),{"type":"sleep","id":"other","duration":0}]}), json!(4), false, &[json!(7)], json!({"receipt":7,"other":4})).await;
}

#[tokio::test]
async fn conditional_restarts_with_selected_branch_receipt() {
    restart(json!({"type":"conditional","steps":[effect(),{"type":"sleep","id":"other","duration":0}],"predicates":[true,false]}), json!(4), false, &[json!(7)], json!(7)).await;
}

#[tokio::test]
async fn foreach_restarts_with_distinct_ordered_item_receipts() {
    restart(json!({"type":"foreach","step":effect(),"opts":{"concurrency":2}}), json!([1,2]), true, &[json!(7),json!(3)], json!([7,3])).await;
}

#[tokio::test]
async fn foreach_restarts_remaining_items_after_receipt() {
    let step = json!({"type":"mapping","id":"receipt","mapConfig":"{\"value\":{\"value\":3}}"});
    restart_with_count(json!({"type":"foreach","step":step,"opts":{"concurrency":2}}), json!([1,2]), true, &[json!({"value":7})], json!([{"value":7},{"value":3}]), 3).await;
}

#[tokio::test]
async fn loop_continues_after_completed_iteration() {
    let step = json!({"type":"mapping","id":"receipt","mapConfig":"{\"again\":{\"value\":false}}"});
    restart_with_count(json!({"type":"loop","loopType":"dowhile","step":step,"condition":{"op":"truthy","value":{"path":"again"}}}), json!({}), true, &[json!({"again":true})], json!({"again":false}), 3).await;
}

#[tokio::test]
async fn loop_recovers_interrupted_parallel_iteration_with_current_results() {
    let id = "loop-interrupted-parallel";
    let run = "loop-interrupted-parallel-run";
    let definition = native_tests::workflow(id, json!({}), json!([
        {"type":"loop","loopType":"dowhile","maxIterations":2,
         "condition":{"op":"truthy","value":{"path":"again"}},
         "step":{"type":"sequence","steps":[
             {"type":"parallel","id":"branches","steps":[effect(),{"type":"sleep","id":"other","duration":0}]},
             {"type":"mapping","id":"decision","mapConfig":"{\"again\":{\"step\":\"receipt\",\"path\":\"again\"}}"}
         ]}},
        {"type":"sleep","id":"finish","duration":0}
    ]));
    let (_db, storage, workflow) = native_tests::fixture(id, definition, run).await;
    let digest = engine::fingerprint(&workflow).expect("fingerprint");
    let key = journal::RunKey { workflow: id, run, digest: &digest };
    let owner = claim_run_ownership(&storage.pool, run, "original-owner", 60000, false, None)
        .await.expect("ownership").record.expect("owner");
    let fence = RunWriteFence { run_id: run, owner_id: &owner.owner_id, generation: owner.generation };
    let input = json!({});
    let mut header = execution_header(&json!({"runId":run,"status":"running","steps":{},"stepExecutionPath":[],"input":input}), None, &workflow, chrono::Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running',header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4")
        .bind(id).bind(run).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await.expect("running");
    journal::append(&storage.pool, key, fence, 1, &native::admitted(&workflow, &input, &json!({"inputData":input}))).await.expect("admitted");
    journal::append(&storage.pool, key, fence, 2, &json!({"type":"started","index":0,"startedAtMs":1})).await.expect("started");
    for (seq, path, step_id, output) in [
        (3, "0/0/0/0", "receipt", json!({"again":true})),
        (4, "0/0/0/1", "other", json!({})),
        (5, "0/0/1", "decision", json!({"again":true})),
        (6, "0/1/0/0", "receipt", json!({"again":false})),
    ] {
        let event = json!({"type":"progress","index":0,"instancePath":path,"id":step_id,
            "key":format!("{step_id}@{path}"),"startedAtMs":1,
            "step":{"status":"success","input":{},"output":output,"startedAt":1,"endedAt":2,"instancePath":path}});
        journal::append(&storage.pool, key, fence, seq, &event).await.expect("receipt");
    }
    release_run_ownership(&storage.pool, run, owner.generation, &owner.owner_id).await.expect("release");
    recovery::recover_one(&storage, id, run).await.expect("takeover");
    let detail = read_v2_workflow_run_detail(&storage.pool, id, run).await.expect("detail").expect("run");
    assert_eq!(detail.snapshot["status"], "success");
    assert_eq!(detail.snapshot["result"], json!({"again":false}));
    let records = journal::read(&storage.pool, key).await.expect("journal");
    assert_eq!(records.iter().filter(|event| event["id"] == "receipt").count(), 2);
    assert_eq!(records.iter().find(|event| event["instancePath"] == "0/1/1").expect("second decision")["step"]["output"], json!({"again":false}));
}

#[tokio::test]
async fn do_while_restarts_from_completed_iterations() {
    restart(json!({"type":"loop","loopType":"dowhile","step":effect(),"condition":{"op":"truthy","value":{"path":"again"}}}), json!({}), true, &[json!({"again":true}),json!({"again":false})], json!({"again":false})).await;
}

#[tokio::test]
async fn do_until_restarts_from_completed_iterations() {
    restart(json!({"type":"loop","loopType":"dountil","step":effect(),"condition":{"op":"truthy","value":{"path":"done"}}}), json!({}), true, &[json!({"done":false}),json!({"done":true})], json!({"done":true})).await;
}

#[tokio::test]
async fn takeover_skips_retained_timer_in_fork() {
    let id = "replay-timer-takeover";
    let source = "timer-source";
    let fork = "timer-fork";
    let definition = native_tests::workflow(id, json!({}), json!([
        {"id":"wait","type":"sleep","duration":3600000},
        {"id":"finish","type":"sleep","duration":0}
    ]));
    let (_db, storage, workflow) = native_tests::fixture(id, definition, source).await;
    crate::units::workflows::persist_prepared_run(MountedRun { pool:&storage.pool, workflow_id:id, workflow:&workflow, run_id:fork, project_id:Some(native_tests::PROJECT) }, None).await.expect("prepare fork");
    let digest = engine::fingerprint(&workflow).expect("fingerprint");
    let key = journal::RunKey { workflow:id, run:fork, digest:&digest };
    let owner = claim_run_ownership(&storage.pool, fork, "first-owner", 60000, false, None).await.expect("claim").record.expect("owner");
    let fence = RunWriteFence { run_id:fork, owner_id:&owner.owner_id, generation:owner.generation };
    let retained = json!({"status":"success","input":7,"output":7,"startedAt":1,"endedAt":2,"instancePath":"0"});
    let plan = json!({"source":source,"target":"1","retained":{"0":{"key":"wait","id":"wait","record":retained}},"order":["0"]});
    let mut header = execution_header(&json!({"runId":fork,"status":"running","steps":{},"stepExecutionPath":[],"input":7}), None, &workflow, chrono::Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    header["scarlettReplay"] = plan;
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running',header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4").bind(id).bind(fork).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await.expect("running fork");
    journal::append(&storage.pool, key, fence, 1, &native::admitted(&workflow, &json!(7), &json!({"inputData":7}))).await.expect("admission");
    release_run_ownership(&storage.pool, fork, owner.generation, &owner.owner_id).await.expect("release");
    let original = read_v2_workflow_run_detail(&storage.pool, id, source).await.expect("read source");
    recovery::recover_one(&storage, id, fork).await.expect("takeover");
    let resumed = read_v2_workflow_run_detail(&storage.pool, id, fork).await.expect("read fork").expect("fork");
    assert_eq!(resumed.snapshot["status"], "success");
    assert_eq!(resumed.snapshot["result"], 7);
    assert_eq!(resumed.snapshot["steps"]["wait"], retained);
    let unchanged = read_v2_workflow_run_detail(&storage.pool, id, source).await.expect("read source");
    assert_eq!(unchanged.map(|detail| detail.snapshot), original.map(|detail| detail.snapshot));
}

#[tokio::test]
async fn takeover_keeps_latest_foreach_result_after_retained_item() {
    let id = "replay-foreach-takeover";
    let source = "foreach-source";
    let fork = "foreach-fork";
    let definition = native_tests::workflow(id, json!({}), json!([
        {"id":"items","type":"foreach","opts":{"concurrency":2},"step":{"id":"item","type":"sleep","duration":0}},
        {"id":"finish","type":"mapping","mapConfig":"{\"value\":{\"step\":\"item\",\"path\":\"value\"}}"}
    ]));
    let (_db, storage, workflow) = native_tests::fixture(id, definition, source).await;
    let headers = axum::http::HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let input = json!([{"value":1},{"value":2}]);
    let original = start(&services, MountedRun { pool:&storage.pool, workflow_id:id, workflow:&workflow, run_id:source, project_id:Some(native_tests::PROJECT) }, &json!({"inputData":input}), false).await.expect("source");
    crate::units::workflows::persist_prepared_run(MountedRun { pool:&storage.pool, workflow_id:id, workflow:&workflow, run_id:fork, project_id:Some(native_tests::PROJECT) }, None).await.expect("prepare fork");
    let digest = engine::fingerprint(&workflow).expect("fingerprint");
    let key = journal::RunKey { workflow:id, run:fork, digest:&digest };
    let owner = claim_run_ownership(&storage.pool, fork, "first-owner", 60000, false, None).await.expect("claim").record.expect("owner");
    let fence = RunWriteFence { run_id:fork, owner_id:&owner.owner_id, generation:owner.generation };
    let retained = original["steps"]["item@0/0"].clone();
    let plan = json!({"source":source,"target":"0/1","retained":{"0/0":{"key":"item@0/0","id":"item","record":retained}},"order":["0/0"]});
    let mut header = execution_header(&json!({"runId":fork,"status":"running","steps":{},"stepExecutionPath":[],"input":input}), None, &workflow, chrono::Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    header["scarlettReplay"] = plan;
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running',header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4").bind(id).bind(fork).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await.expect("running fork");
    journal::append(&storage.pool, key, fence, 1, &native::admitted(&workflow, &input, &json!({"inputData":input}))).await.expect("admission");
    journal::append(&storage.pool, key, fence, 2, &json!({"type":"started","index":0,"startedAtMs":1})).await.expect("started");
    journal::append(&storage.pool, key, fence, 3, &json!({"type":"progress","index":0,"instancePath":"0/1","id":"item","key":"item@0/1","startedAtMs":1,"step":{"status":"success","input":{"value":2},"output":{"value":9},"startedAt":1,"endedAt":2,"instancePath":"0/1"}})).await.expect("item receipt");
    journal::append(&storage.pool, key, fence, 4, &json!({"type":"completed","index":0,"output":[{"value":1},{"value":9}],"startedAtMs":1,"endedAtMs":2})).await.expect("completed");
    release_run_ownership(&storage.pool, fork, owner.generation, &owner.owner_id).await.expect("release");
    recovery::recover_one(&storage, id, fork).await.expect("takeover");
    let resumed = read_v2_workflow_run_detail(&storage.pool, id, fork).await.expect("read fork").expect("fork");
    assert_eq!(resumed.snapshot["status"], "success");
    assert_eq!(resumed.snapshot["result"], json!({"value":9}));
    assert_eq!(resumed.snapshot["steps"]["item@0/0"], retained);
    let unchanged = read_v2_workflow_run_detail(&storage.pool, id, source).await.expect("read source").expect("source");
    assert_eq!(unchanged.snapshot["steps"], original["steps"]);
    assert_eq!(unchanged.snapshot["result"], original["result"]);
}

#[tokio::test]
async fn takeover_preserves_retained_steps_in_completed_nested_composite() {
    let id = "replay-composite-takeover";
    let source = "replay-source";
    let fork = "replay-fork";
    let definition = native_tests::workflow(id, json!({}), json!([
        {"id":"outer","type":"sequence","steps":[
            {"id":"pair","type":"parallel","steps":[
                {"id":"left","type":"sleep","duration":0},
                {"id":"right","type":"sleep","duration":0}
            ]}
        ]},
        {"id":"finish","type":"sleep","duration":0}
    ]));
    let (_db, storage, workflow) = native_tests::fixture(id, definition, source).await;
    let headers = axum::http::HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let original = start(&services, MountedRun { pool:&storage.pool, workflow_id:id, workflow:&workflow, run_id:source, project_id:Some(native_tests::PROJECT) }, &json!({"inputData":7}), false).await.expect("source");
    crate::units::workflows::persist_prepared_run(MountedRun { pool:&storage.pool, workflow_id:id, workflow:&workflow, run_id:fork, project_id:Some(native_tests::PROJECT) }, None).await.expect("prepare fork");
    let digest = engine::fingerprint(&workflow).expect("fingerprint");
    let key = journal::RunKey { workflow:id, run:fork, digest:&digest };
    let owner = claim_run_ownership(&storage.pool, fork, "first-owner", 60000, false, None).await.expect("claim").record.expect("owner");
    let fence = RunWriteFence { run_id:fork, owner_id:&owner.owner_id, generation:owner.generation };
    let retained = original["steps"]["left"].clone();
    let plan = json!({"source":source,"target":"0/0/1","input":9,"retained":{"0/0/0":{"key":"left","id":"left","record":retained}},"order":["0/0/0"]});
    let mut header = execution_header(&json!({"runId":fork,"status":"running","steps":{},"stepExecutionPath":[],"input":7}), None, &workflow, chrono::Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    header["scarlettReplay"] = plan;
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running',header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4").bind(id).bind(fork).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await.expect("running fork");
    journal::append(&storage.pool, key, fence, 1, &native::admitted(&workflow, &json!(7), &json!({"inputData":7}))).await.expect("admission");
    journal::append(&storage.pool, key, fence, 2, &json!({"type":"started","index":0,"startedAtMs":1})).await.expect("started");
    for (seq, path, name, output) in [(3, "0/0/1", "right", json!(9)), (4, "0/0", "pair", json!({"left":7,"right":9}))] {
        journal::append(&storage.pool, key, fence, seq, &json!({"type":"progress","index":0,"instancePath":path,"id":name,"key":name,"startedAtMs":1,"step":{"status":"success","input":7,"output":output,"startedAt":1,"endedAt":2,"instancePath":path}})).await.expect("progress");
    }
    release_run_ownership(&storage.pool, fork, owner.generation, &owner.owner_id).await.expect("release");
    recovery::recover_one(&storage, id, fork).await.expect("takeover");
    let resumed = read_v2_workflow_run_detail(&storage.pool, id, fork).await.expect("read fork").expect("fork");
    assert_eq!(resumed.snapshot["status"], "success");
    assert_eq!(resumed.snapshot["result"], json!({"left":7,"right":9}));
    assert_eq!(resumed.snapshot["steps"]["left"], original["steps"]["left"]);
    assert_eq!(resumed.snapshot["steps"]["right"]["output"], 9);
    let unchanged = read_v2_workflow_run_detail(&storage.pool, id, source).await.expect("read source").expect("source");
    assert_eq!(unchanged.snapshot["steps"], original["steps"]);
    assert_eq!(unchanged.snapshot["result"], original["result"]);
}
