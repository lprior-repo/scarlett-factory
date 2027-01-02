use super::*;
use scarlett_runtime::pg::workflow_owner_leases::{claim_run_ownership, release_run_ownership};

#[tokio::test]
async fn foreach_limits_nested_work_and_preserves_order() -> anyhow::Result<()> {
    let id = "bounded-composite-items";
    let run = "bounded-composite-items-run";
    let workflow = native_tests::workflow(id, json!({}), json!([{
        "type":"foreach", "id":"items", "opts":{"concurrency":2},
        "step":{"type":"sequence", "id":"sequence", "steps":[
            {"type":"sleep", "id":"wait", "duration":200},
            {"type":"branch", "id":"choice", "predicates":[true], "steps":[
                {"type":"parallel", "id":"pair", "steps":[
                    {"type":"sleep", "id":"left", "duration":0},
                    {"type":"sleep", "id":"right", "duration":0}
                ]}
            ]}
        ]}
    }]));
    let (_db, storage, workflow) = native_tests::try_fixture(id, workflow, run).await?;
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let input = json!([1,2,3,4,5]);
    let result = native_tests::checked(start(&services, MountedRun { pool: &storage.pool, workflow_id: id, workflow: &workflow, run_id: run, project_id: Some(native_tests::PROJECT) }, &json!({"inputData":input}), false).await).await?;
    let expected = json!([
        {"left":1,"right":1},{"left":2,"right":2},{"left":3,"right":3},
        {"left":4,"right":4},{"left":5,"right":5}
    ]);
    assert_eq!(result["status"], "success");
    assert_eq!(result["result"], expected);
    let digest = engine::fingerprint(&workflow).map_err(anyhow::Error::msg)?;
    let key = journal::RunKey { workflow: id, run, digest: &digest };
    let records = journal::read(&storage.pool, key).await?;
    let mut active = 0;
    let mut peak = 0;
    for record in records.iter().filter(|record| record["id"] == "wait") {
        if record.get("step").is_some() { active -= 1; } else { active += 1; peak = peak.max(active); }
        assert!(active <= 2, "concurrency limit exceeded");
        assert!(active >= 0, "completion without a start");
    }
    assert_eq!(active, 0);
    assert_eq!(peak, 2);
    assert_eq!(scarlett_runtime::workflow::replay::inspect(&records).map_err(anyhow::Error::msg)?["result"], expected);
    Ok(())
}

#[tokio::test]
async fn takeover_schedules_earliest_parallel_timer() -> anyhow::Result<()> {
    let id = "parallel-earliest-wake";
    let run = "parallel-earliest-wake-run";
    let workflow = native_tests::workflow(id, json!({}), json!([
        {"type":"loop","id":"outer","loopType":"dountil","condition":true,"maxIterations":1,"step":
            {"type":"parallel","id":"pair","steps":[
                {"type":"sleep","id":"slow","duration":60000},
                {"type":"sleep","id":"fast","duration":30000}
            ]}}
    ]));
    let (_db, storage, workflow) = native_tests::try_fixture(id, workflow, run).await?;
    let digest = engine::fingerprint(&workflow).map_err(anyhow::Error::msg)?;
    let key = journal::RunKey { workflow: id, run, digest: &digest };
    let owner = claim_run_ownership(&storage.pool, run, "original-owner", 60000, false, None).await?.record.ok_or_else(|| anyhow::anyhow!("owner"))?;
    let fence = RunWriteFence { run_id: run, owner_id: &owner.owner_id, generation: owner.generation };
    let mut header = execution_header(&json!({"runId":run,"status":"running","steps":{},"stepExecutionPath":[],"input":{}}), None, &workflow, Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running',header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4")
        .bind(id).bind(run).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await?;
    let started = Utc::now().timestamp_millis();
    journal::append(&storage.pool, key, fence, 1, &native::admitted(&workflow, &json!({}), &json!({"inputData":{}}))).await?;
    journal::append(&storage.pool, key, fence, 2, &json!({"type":"started","index":0,"startedAtMs":started})).await?;
    for (seq, path, name) in [(3,"0/0/0","slow"),(4,"0/0/1","fast")] {
        journal::append(&storage.pool, key, fence, seq, &json!({"type":"progress","index":0,"instancePath":path,"startedAtMs":started,"id":name,"key":format!("{name}@{path}")})).await?;
    }
    release_run_ownership(&storage.pool, run, owner.generation, &owner.owner_id).await?;
    recovery::recover_one(&storage, id, run).await.map_err(anyhow::Error::msg)?;
    let header: Value = sqlx::query_scalar("SELECT header FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2 AND project_id=$3")
        .bind(id).bind(run).bind(native_tests::PROJECT).fetch_one(&storage.pool).await?;
    assert_eq!(header["scarlettRecoveryAt"], json!(started + 30000));
    Ok(())
}
