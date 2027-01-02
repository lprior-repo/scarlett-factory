use super::*;
use scarlett_runtime::pg::{
    workflow_owner_leases::{claim_run_ownership, release_run_ownership},
    workflow_snapshot_compat::read_v2_workflow_run_detail,
};

#[tokio::test]
async fn loop_limit_survives_takeover_and_uses_latest_output() -> anyhow::Result<()> {
    for (kind, keep_going) in [("dowhile", true), ("dountil", false)] {
        for terminate in [false, true] {
            let id = "bounded-loop";
            let run = "bounded-loop-run";
            let next = if terminate { !keep_going } else { keep_going };
            let map = json!({"flag":{"value":next}}).to_string();
            let definition = native_tests::workflow(id, json!({}), json!([
                {"id":"repeat","type":"loop","loopType":kind,"maxIterations":2,
                 "condition":{"op":"truthy","value":{"path":"flag"}},
                 "step":{"id":"decision","type":"mapping","mapConfig":map}},
                {"id":"finish","type":"sleep","duration":0}
            ]));
            let (_db, storage, workflow) = native_tests::try_fixture(id, definition, run).await?;
            let digest = engine::fingerprint(&workflow).map_err(anyhow::Error::msg)?;
            let key = journal::RunKey { workflow: id, run, digest: &digest };
            let owner = claim_run_ownership(&storage.pool, run, "first-owner", 60000, false, None)
                .await?.record.ok_or_else(|| anyhow::anyhow!("owner"))?;
            let fence = RunWriteFence { run_id: run, owner_id: &owner.owner_id, generation: owner.generation };
            let input = json!({"flag":!keep_going});
            let first = json!({"flag":keep_going});
            let mut header = execution_header(&json!({"runId":run,"status":"running","steps":{},"stepExecutionPath":[],"input":input}), None, &workflow, Utc::now());
            header["scarlettEngine"] = json!("scarlett-v1");
            header["scarlettDigest"] = json!(&digest);
            sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running',header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4")
                .bind(id).bind(run).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await?;
            journal::append(&storage.pool, key, fence, 1, &native::admitted(&workflow, &input, &json!({"inputData":input}))).await?;
            journal::append(&storage.pool, key, fence, 2, &json!({"type":"started","index":0,"startedAtMs":1})).await?;
            journal::append(&storage.pool, key, fence, 3, &json!({"type":"progress","index":0,"instancePath":"0/0","id":"decision","key":"decision@0/0","startedAtMs":1,"step":{"status":"success","input":input,"output":first,"startedAt":1,"endedAt":2,"instancePath":"0/0"}})).await?;
            release_run_ownership(&storage.pool, run, owner.generation, &owner.owner_id).await?;
            recovery::recover_one(&storage, id, run).await.map_err(anyhow::Error::msg)?;
            let detail = read_v2_workflow_run_detail(&storage.pool, id, run).await?.ok_or_else(|| anyhow::anyhow!("run"))?;
            let records = journal::read(&storage.pool, key).await?;
            let replay = scarlett_runtime::workflow::replay::inspect(&records).map_err(anyhow::Error::msg)?;
            assert_eq!(records.iter().filter(|event| event["id"] == "decision" && event.get("step").is_some()).count(), 2);
            assert_eq!(detail.snapshot["steps"]["decision@0/1"]["input"], first);
            assert_eq!(detail.snapshot["steps"]["decision@0/1"]["output"], json!({"flag":next}));
            if terminate {
                assert_eq!(detail.snapshot["status"], "success");
                assert_eq!(detail.snapshot["result"], json!({"flag":next}));
                assert_eq!(replay["result"], json!({"flag":next}));
            } else {
                assert_eq!(detail.snapshot["status"], "failed");
                assert_eq!(detail.snapshot["error"]["message"], "Loop exceeded its iteration limit of 2");
                assert_eq!(replay["status"], "failed");
                assert_eq!(replay["error"]["message"], "Loop exceeded its iteration limit of 2");
                assert!(detail.snapshot["steps"].get("finish").is_none());
            }
        }
    }
    Ok(())
}
