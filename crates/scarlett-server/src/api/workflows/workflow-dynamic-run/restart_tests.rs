use super::*;
use axum::{body::to_bytes, http::HeaderMap};
use scarlett_runtime::{
    pg::workflow_execution_lease::{WorkflowLeaseRequest, with_workflow_run_lease},
    workflow::{journal, replay},
};
use serde_json::json;

#[tokio::test]
async fn restart_rejects_admission_without_identity() -> anyhow::Result<()> {
    let id = "restart-no-identity";
    let run_id = "restart-no-identity-run";
    let definition = native_tests::workflow(id, json!({}), json!([{"id":"wait","type":"sleep","duration":0}]));
    let (_db, storage, definition) = native_tests::try_fixture(id, definition, run_id).await?;
    let digest = engine::fingerprint(&definition).map_err(anyhow::Error::msg)?;
    let mut header = execution_header(&json!({"runId":run_id,"status":"running","steps":{},"stepExecutionPath":[],"input":{}}), None, &definition, chrono::Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running', header=$3 WHERE workflow_name=$1 AND run_id=$2 AND project_id=$4")
        .bind(id).bind(run_id).bind(header).bind(native_tests::PROJECT).execute(&storage.pool).await?;
    let owner = "restart-identity-owner";
    let lease = with_workflow_run_lease(&storage.pool, WorkflowLeaseRequest { run_id, owner_id: owner, lease_ttl_ms: Some(30_000.0), force: true, back_off: false }, async |fence| {
        journal::append(&storage.pool, journal::RunKey { workflow:id, run:run_id, digest:&digest }, fence, 1, &native::admitted(&definition, &json!({}), &json!({"inputData":{}}))).await?;
        Ok::<(), sqlx::Error>(())
    }).await?;
    match lease {
        scarlett_runtime::pg::workflow_execution_lease::LeasedWorkflowRun::Settled(result) => result?,
        _ => anyhow::bail!("fixture workflow lease did not settle"),
    }
    let scope = StoredScope::new("local", native_tests::PROJECT.parse()?, "local");
    let request = axum::http::Request::builder().body(axum::body::Body::from("{}"))?;
    let response = restart::handle(&storage, &scope, id, Some(run_id), "restart-async", request, &HeaderMap::new()).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn pinned_running_run_restarts_from_journal() -> anyhow::Result<()> {
    restart_with_timer(json!({"id":"wait","type":"sleep","duration":3600000})).await?;
    Ok(())
}

#[tokio::test]
async fn absolute_deadline_preserves_the_previous_output_after_restart() -> anyhow::Result<()> {
    let deadline = chrono::Utc::now() - chrono::Duration::minutes(30);
    restart_with_timer(json!({"id":"wait","type":"sleepUntil","date":deadline.to_rfc3339()})).await?;
    Ok(())
}

async fn restart_with_timer(timer: Value) -> anyhow::Result<()> {
    let id = "restart-integration";
    let run_id = "restart-run";
    let graph = json!([
        {"id":"prefix","type":"mapping","mapConfig":"{\"value\":{\"value\":\"sentinel\"}}"},
        timer
    ]);
    let (db, storage, definition) = super::native_tests::try_fixture(
        id,
        super::native_tests::workflow(id, json!({"scarlettEngine":"scarlett-v1"}), graph),
        run_id,
    )
    .await?;
    let digest = scarlett_core::workflows::engine::fingerprint(&definition).map_err(anyhow::Error::msg)?;
    let pending =
        json!({"runId":run_id,"status":"running","steps":{},"stepExecutionPath":[],"input":{}});
    let mut header = execution_header(&pending, None, &definition, chrono::Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status='running', header=$3 WHERE workflow_name=$1 AND run_id=$2")
        .bind(id).bind(run_id).bind(sqlx::types::Json(&header)).execute(&storage.pool).await?;
    let owner = uuid::Uuid::new_v4().to_string();
    let elapsed = chrono::Utc::now().timestamp_millis() - 7_200_000;
    let completed_at = elapsed + 1_000;
    let lease = with_workflow_run_lease(&storage.pool, WorkflowLeaseRequest { run_id, owner_id: &owner, lease_ttl_ms: Some(30_000.0), force: true, back_off: false }, async |fence| {
        journal::append(&storage.pool, journal::RunKey { workflow:id, run:run_id, digest:&digest }, fence, 1, &native::admitted(&definition, &json!({}), &json!({"inputData":{}}))).await?;
        journal::append(&storage.pool, journal::RunKey { workflow:id, run:run_id, digest:&digest }, fence, 2, &json!({"type":"started","index":0,"startedAtMs":elapsed})).await?;
        journal::append(&storage.pool, journal::RunKey { workflow:id, run:run_id, digest:&digest }, fence, 3, &json!({"type":"completed","index":0,"output":{"value":"sentinel"},"startedAtMs":elapsed,"endedAtMs":completed_at})).await?;
        journal::append(&storage.pool, journal::RunKey { workflow:id, run:run_id, digest:&digest }, fence, 4, &json!({"type":"started","index":1,"startedAtMs":elapsed})).await?;
        Ok::<(), sqlx::Error>(())
    }).await?;
    match lease {
        scarlett_runtime::pg::workflow_execution_lease::LeasedWorkflowRun::Settled(result) => result?,
        _ => anyhow::bail!("fixture workflow lease did not settle"),
    }
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services {
        storage: &storage,
        extensions: &extensions,
        headers: &headers,
    };
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: id,
        workflow: &definition,
        run_id,
        project_id: Some(super::native_tests::PROJECT),
    };
    let result = match start(&services, run, &json!({"inputData":{}}), true).await {
        Ok(result) => result,
        Err(response) => {
            let status = response.status();
            let body = to_bytes(response.into_body(), 64 * 1024)
                .await?;
            panic!(
                "restart rejected with HTTP {status}: {}",
                String::from_utf8_lossy(&body)
            );
        }
    };
    assert_eq!(result["status"], "success");
    assert_eq!(result["result"], json!({"value":"sentinel"}));
    assert_eq!(
        result["steps"]["prefix"]["output"],
        json!({"value":"sentinel"})
    );
    assert_eq!(result["stepExecutionPath"], json!(["prefix", "wait"]));
    assert_eq!(result["steps"]["wait"]["input"], json!({"value":"sentinel"}));
    assert_eq!(result["steps"]["wait"]["output"], json!({"value":"sentinel"}));
    let digest = scarlett_core::workflows::engine::fingerprint(&definition).map_err(anyhow::Error::msg)?;
    let records = journal::read(
        &storage.pool,
        journal::RunKey {
            workflow: id,
            run: run_id,
            digest: &digest,
        },
    )
    .await?;
    assert_eq!(
        replay::inspect(&records).map_err(anyhow::Error::msg)?["status"],
        "success"
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record["type"] == "started")
            .count(),
        2
    );
    let mismatch = start(
        &services,
        run,
        &json!({"inputData":{"mismatch":true}}),
        true,
    )
    .await;
    assert!(mismatch.is_err());
    let after = journal::read(
        &storage.pool,
        journal::RunKey {
            workflow: id,
            run: run_id,
            digest: &digest,
        },
    )
    .await?;
    assert_eq!(after, records);
    drop(db);
    Ok(())
}
