use super::*;
use scarlett_core::workflows::engine;
use scarlett_runtime::{
    pg::{
        workflow_owner_leases::{claim_run_ownership, get_run_ownership, release_run_ownership},
        workflow_snapshot_compat::read_v2_workflow_run_detail,
    },
    workflow::{journal, replay},
};
use serde_json::json;
use std::time::Duration;

#[tokio::test]
#[ignore]
async fn native_recovery_uses_admitted_graph_after_active_deployment_changes() -> anyhow::Result<()> {
    let workflow_id = "native-recovery-deployment-change";
    let run_id = "native-recovery-deployment-run";
    let original_graph = json!([{"id":"result","type":"mapping","mapConfig":"{\"value\":{\"value\":\"original\"}}"}]);
    let original = super::native_tests::workflow(
        workflow_id,
        json!({"scarlettEngine":"scarlett-v1"}),
        original_graph,
    );
    let (db, storage, original) = super::native_tests::try_fixture(workflow_id, original, run_id).await?;
    let body = json!({"inputData":{"original":"input"}});
    let digest = engine::fingerprint(&original).map_err(anyhow::Error::msg)?;
    let admission = native::admitted(&original, &body["inputData"], &body);
    let owner = claim_run_ownership(
        &storage.pool,
        run_id,
        "deployment-seed-owner",
        30 * 60 * 1000,
        false,
        None,
    )
    .await?
    .record.ok_or_else(|| anyhow::anyhow!("seed owner record"))?;
    let fence = RunWriteFence {
        run_id,
        generation: owner.generation,
        owner_id: &owner.owner_id,
    };
    let pending = json!({"runId":run_id,"status":"running","steps":{},"stepExecutionPath":[],"input":body["inputData"]});
    let mut header = execution_header(&pending, None, &original, chrono::Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status = 'running', header = $3 WHERE workflow_name = $1 AND run_id = $2").bind(workflow_id).bind(run_id).bind(sqlx::types::Json(&header)).execute(&storage.pool).await?;
    let key = journal::RunKey {
        workflow: workflow_id,
        run: run_id,
        digest: &digest,
    };
    journal::append(&storage.pool, key, fence, 1, &admission)
        .await?;
    journal::append(
        &storage.pool,
        key,
        fence,
        2,
        &json!({"type":"started","index":0,"startedAtMs":0}),
    )
    .await?;
    let changed = sqlx::query(
        "UPDATE public.scarlett_workflow_definitions SET graph = $2 WHERE id = $1",
    )
    .bind(workflow_id)
    .bind(
        json!([{"id":"result","type":"mapping","mapConfig":"{\"value\":{\"value\":\"current\"}}"}]),
    )
    .execute(&storage.pool)
    .await?;
    assert_eq!(changed.rows_affected(), 1);
    let active_graph: serde_json::Value =
        sqlx::query_scalar("SELECT graph FROM public.scarlett_workflow_definitions WHERE id = $1")
            .bind(workflow_id)
            .fetch_one(&storage.pool)
            .await?;
    assert_eq!(
        active_graph[0]["mapConfig"],
        "{\"value\":{\"value\":\"current\"}}"
    );
    release_run_ownership(&storage.pool, run_id, owner.generation, &owner.owner_id)
        .await?;
    super::recovery::recover_one(&storage, workflow_id, run_id)
        .await.map_err(anyhow::Error::msg)?;
    let detail = read_v2_workflow_run_detail(&storage.pool, workflow_id, run_id)
        .await?.ok_or_else(|| anyhow::anyhow!("run detail row"))?;
    assert_eq!(detail.snapshot["result"], json!({"value":"original"}));
    let records = journal::read(&storage.pool, key)
        .await?;
    assert_eq!(
        records.last().ok_or_else(|| anyhow::anyhow!("missing terminal event"))?["output"],
        json!({"value":"original"})
    );
    drop(db);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn native_recovery_rejects_changed_pinned_definition_before_writes() -> anyhow::Result<()> {
    let workflow_id = "native-recovery-corrupt-pin";
    let run_id = "native-recovery-corrupt-pin-run";
    let graph = json!([{"id":"result","type":"mapping","mapConfig":"{\"value\":{\"value\":\"original\"}}"}]);
    let definition =
        super::native_tests::workflow(workflow_id, json!({"scarlettEngine":"scarlett-v1"}), graph);
    let (db, storage, definition) =
        super::native_tests::try_fixture(workflow_id, definition, run_id).await?;
    let body = json!({"inputData":{"original":"input"}});
    let digest = engine::fingerprint(&definition).map_err(anyhow::Error::msg)?;
    let mut admission = native::admitted(&definition, &body["inputData"], &body);
    admission["pinnedDefinition"]["inputSchema"] = json!({"changed":true});
    let owner = claim_run_ownership(
        &storage.pool,
        run_id,
        "corrupt-pin-owner",
        30 * 60 * 1000,
        false,
        None,
    )
    .await?
    .record.ok_or_else(|| anyhow::anyhow!("seed owner record"))?;
    let fence = RunWriteFence {
        run_id,
        generation: owner.generation,
        owner_id: &owner.owner_id,
    };
    let pending = json!({"runId":run_id,"status":"running","steps":{},"stepExecutionPath":[],"input":body["inputData"]});
    let mut header = execution_header(&pending, None, &definition, chrono::Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status = 'running', header = $3 WHERE workflow_name = $1 AND run_id = $2").bind(workflow_id).bind(run_id).bind(sqlx::types::Json(&header)).execute(&storage.pool).await?;
    let key = journal::RunKey {
        workflow: workflow_id,
        run: run_id,
        digest: &digest,
    };
    journal::append(&storage.pool, key, fence, 1, &admission)
        .await?;
    journal::append(
        &storage.pool,
        key,
        fence,
        2,
        &json!({"type":"started","index":0,"startedAtMs":0}),
    )
    .await?;
    release_run_ownership(&storage.pool, run_id, owner.generation, &owner.owner_id)
        .await?;
    native_tests::failure(super::recovery::recover_one(&storage, workflow_id, run_id)
        .await, "changed pin must be rejected")?;
    let records = journal::read(&storage.pool, key)
        .await?;
    assert_eq!(records.len(), 2);
    let (status, header): (String, serde_json::Value) = sqlx::query_as("SELECT status, header FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2").bind(workflow_id).bind(run_id).fetch_one(&storage.pool).await?;
    assert_eq!(status, "running");
    assert_eq!(header["scarlettDigest"], digest);
    drop(db);
    Ok(())
}
async fn seed_running(
    storage: &ProjectReads,
    workflow_id: &str,
    run_id: &str,
    definition: &Value,
    graph_index: usize,
    started_at: i64,
) -> anyhow::Result<String> {
    let body = json!({"inputData":{"original":"input"}});
    let digest = engine::fingerprint(definition).map_err(anyhow::Error::msg)?;
    let owner = claim_run_ownership(
        &storage.pool,
        run_id,
        "recovery-fixture-owner",
        30 * 60 * 1000,
        false,
        None,
    )
    .await?
    .record.ok_or_else(|| anyhow::anyhow!("seed owner record"))?;
    let fence = RunWriteFence {
        run_id,
        generation: owner.generation,
        owner_id: &owner.owner_id,
    };
    let pending = json!({"runId":run_id,"status":"running","steps":{},"stepExecutionPath":[],"input":body["inputData"]});
    let mut header = execution_header(&pending, None, definition, chrono::Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status = 'running', header = $3 WHERE workflow_name = $1 AND run_id = $2")
        .bind(workflow_id)
        .bind(run_id)
        .bind(sqlx::types::Json(&header))
        .execute(&storage.pool)
        .await?;
    let key = journal::RunKey {
        workflow: workflow_id,
        run: run_id,
        digest: &digest,
    };
    journal::append(
        &storage.pool,
        key,
        fence,
        1,
        &native::admitted(definition, &body["inputData"], &body),
    )
    .await?;
    if graph_index > 0 {
        journal::append(
            &storage.pool,
            key,
            fence,
            2,
            &json!({"type":"started","index":graph_index,"startedAtMs":started_at}),
        )
        .await?;
    }
    release_run_ownership(&storage.pool, run_id, owner.generation, &owner.owner_id)
        .await?;
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_run_owners WHERE \"runId\" = $1 AND \"leaseExpiresAt\" IS NOT NULL)",
    )
    .bind(run_id)
    .fetch_one(&storage.pool)
    .await?;
    assert!(!live, "fixture owner must be released");
    Ok(digest)
}

#[tokio::test]
#[ignore]
async fn native_recovery_parks_a_long_timer_and_releases_its_lease() -> anyhow::Result<()> {
    let workflow_id = "native-recovery-deferred-timer";
    let run_id = "native-recovery-deferred-timer-run";
    let graph = json!([
        {"id":"wait","type":"sleep","duration":60_000.0},
        {"id":"result","type":"mapping","mapConfig":"{\"value\":{\"value\":\"done\"}}"}
    ]);
    let definition =
        super::native_tests::workflow(workflow_id, json!({"scarlettEngine":"scarlett-v1"}), graph);
    let (db, storage, definition) =
        super::native_tests::try_fixture(workflow_id, definition, run_id).await?;
    let digest = seed_running(&storage, workflow_id, run_id, &definition, 0, 0).await?;
    let key = journal::RunKey {
        workflow: workflow_id,
        run: run_id,
        digest: &digest,
    };
    let started = std::time::Instant::now();
    tokio::time::timeout(
        Duration::from_secs(5),
        super::recovery::recover_one(&storage, workflow_id, run_id),
    )
    .await?.map_err(anyhow::Error::msg)?;
    assert!(started.elapsed() < Duration::from_secs(5));
    let (status, header): (String, Value) = sqlx::query_as(
        "SELECT status, header FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(status, "running");
    let wake = header["scarlettRecoveryAt"].as_i64().ok_or_else(|| anyhow::anyhow!("wake timestamp"))?;
    assert!(wake > chrono::Utc::now().timestamp_millis());
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_run_owners WHERE \"runId\" = $1 AND \"leaseExpiresAt\" IS NOT NULL)",
    )
    .bind(run_id)
    .fetch_one(&storage.pool)
    .await?;
    assert!(!live, "deferred recovery must release its lease");
    let records = journal::read(&storage.pool, key).await?;
    assert_eq!(records.len(), 2);
    assert_eq!(records[1]["type"], "started");
    assert!(!recovery_scan_ids(&storage).await?.contains(&(workflow_id.to_owned(), run_id.to_owned())));
    sqlx::query("UPDATE public.scarlett_workflow_runs SET header = jsonb_set(header, '{scarlettRecoveryAt}', '0'::jsonb) WHERE workflow_name = $1 AND run_id = $2")
        .bind(workflow_id)
        .bind(run_id)
        .execute(&storage.pool)
        .await?;
    assert!(recovery_scan_ids(&storage).await?.contains(&(workflow_id.to_owned(), run_id.to_owned())));
    drop(db);
    Ok(())
}

async fn recovery_scan_ids(storage: &ProjectReads) -> Result<Vec<(String, String)>, sqlx::Error> {
    let now = chrono::Utc::now().timestamp_millis();
    sqlx::query_as(
        "SELECT r.workflow_name, r.run_id FROM public.scarlett_workflow_runs r
         LEFT JOIN public.scarlett_workflow_run_owners o ON o.\"runId\" = r.run_id
         WHERE r.status = 'running'
           AND (o.\"runId\" IS NULL OR o.\"leaseExpiresAt\" IS NULL OR o.\"leaseExpiresAt\" <= $1)
           AND (r.header->>'scarlettRecoveryAt' IS NULL
             OR r.header->>'scarlettRecoveryAt' !~ '^[0-9]+$'
             OR (r.header->>'scarlettRecoveryAt')::bigint <= $1)",
    )
    .bind(now)
    .fetch_all(&storage.pool)
    .await
}

#[tokio::test]
#[ignore]
async fn native_recovery_marks_a_run_failed_after_three_failures() -> anyhow::Result<()> {
    let workflow_id = "native-recovery-retry-limit";
    let run_id = "native-recovery-retry-limit-run";
    let graph = json!([{"id":"result","type":"mapping","mapConfig":"{\"value\":{\"value\":\"done\"}}"}]);
    let definition =
        super::native_tests::workflow(workflow_id, json!({"scarlettEngine":"scarlett-v1"}), graph);
    let (db, storage, definition) =
        super::native_tests::try_fixture(workflow_id, definition, run_id).await?;
    seed_running(&storage, workflow_id, run_id, &definition, 0, 0).await?;
    sqlx::query("UPDATE public.scarlett_workflow_engine_events SET record = jsonb_set(record, '{graph}', 'null'::jsonb) WHERE workflow_name = $1 AND run_id = $2 AND seq = 1")
        .bind(workflow_id)
        .bind(run_id)
        .execute(&storage.pool)
        .await?;
    for attempt in 1..=3 {
        let (status, header): (String, Value) = {
            let result = super::recovery::attempt(&storage, workflow_id, run_id).await;
            assert!(result.is_err(), "broken graph must fail attempt {attempt}");
            super::recovery::record_failure(
                &storage,
                workflow_id,
                run_id,
                "broken admission pin",
            )
            .await?;
            sqlx::query_as(
                "SELECT status, header FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
            )
            .bind(workflow_id)
            .bind(run_id)
            .fetch_one(&storage.pool)
            .await?
        };
        if attempt < 3 {
            assert_eq!(status, "running");
            assert_eq!(header["scarlettRecoveryFailures"], attempt);
        } else {
            assert_eq!(status, "failed");
            assert_eq!(header["scarlettRecoveryFailures"], 3);
            assert!(header["error"]["message"].as_str().is_some_and(|message| message.contains("3 attempts")));
        }
    }
    let snapshot: Value = sqlx::query_scalar(
        "SELECT snapshot FROM public.scarlett_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(snapshot["status"], "failed");
    drop(db);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn native_recovery_reenters_after_owner_release() -> anyhow::Result<()> {
    let workflow_id = "native-recovery-integration";
    let run_id = "native-recovery-run";
    let graph = json!([
        {"id":"result","type":"mapping","mapConfig":"{\"value\":{\"value\":\"recovered\"}}"}
    ]);
    let definition =
        super::native_tests::workflow(workflow_id, json!({"scarlettEngine":"scarlett-v1"}), graph);
    let (db, storage, definition) =
        super::native_tests::try_fixture(workflow_id, definition, run_id).await?;
    let body = json!({"inputData":{"original":"input"}});
    let digest = engine::fingerprint(&definition).map_err(anyhow::Error::msg)?;
    let owner_id = "recovery-seed-owner";
    let claim = claim_run_ownership(&storage.pool, run_id, owner_id, 30 * 60 * 1000, false, None)
        .await?;
    let owner = claim.record.ok_or_else(|| anyhow::anyhow!("seed owner record"))?;
    let fence = RunWriteFence {
        run_id,
        generation: owner.generation,
        owner_id: &owner.owner_id,
    };
    let pending = json!({"runId":run_id,"status":"running","steps":{},"stepExecutionPath":[],"input":body["inputData"]});
    let mut header = execution_header(&pending, None, &definition, chrono::Utc::now());
    header["scarlettEngine"] = json!("scarlett-v1");
    header["scarlettDigest"] = json!(&digest);
    sqlx::query("UPDATE public.scarlett_workflow_runs SET status = 'running', header = $3 WHERE workflow_name = $1 AND run_id = $2")
        .bind(workflow_id)
        .bind(run_id)
        .bind(sqlx::types::Json(&header))
        .execute(&storage.pool)
        .await?;
    let key = journal::RunKey {
        workflow: workflow_id,
        run: run_id,
        digest: &digest,
    };
    journal::append(
        &storage.pool,
        key,
        fence,
        1,
        &native::admitted(&definition, &body["inputData"], &body),
    )
    .await?;
    journal::append(
        &storage.pool,
        key,
        fence,
        2,
        &json!({"type":"started","index":0,"startedAtMs":0}),
    )
    .await?;
    let blocked = super::recovery::recover_one(&storage, workflow_id, run_id).await;
    blocked.map_err(anyhow::Error::msg)?;
    let still_owned = get_run_ownership(&storage.pool, run_id)
        .await?.ok_or_else(|| anyhow::anyhow!("owner remains"))?;
    assert_eq!(still_owned.generation, owner.generation);
    assert_eq!(still_owned.owner_id, owner.owner_id);
    let blocked_records = journal::read(&storage.pool, key)
        .await?;
    assert_eq!(blocked_records.len(), 2);
    let blocked_status: String = sqlx::query_scalar(
        "SELECT status FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(blocked_status, "running");
    release_run_ownership(&storage.pool, run_id, owner.generation, &owner.owner_id)
        .await?;

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let mut supervisor = tokio::spawn(super::recovery::supervise(storage.clone(), stop_rx));
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            tokio::select! {
                joined = &mut supervisor => {
                    panic!("recovery supervisor exited before completion: {joined:?}");
                }
                row = sqlx::query_as::<_, (String, serde_json::Value)>(
                    "SELECT status, header FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
                )
                .bind(workflow_id)
                .bind(run_id)
                .fetch_optional(&storage.pool) => {
                    let row = row?;
                    if let Some((status, header)) = row {
                        if status == "success" {
                            break Ok::<_, sqlx::Error>(header);
                        }
                        assert_ne!(status, "failed", "recovery run failed: {header}");
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    })
    .await??;
    assert_eq!(result["status"], "success");
    let detail = read_v2_workflow_run_detail(&storage.pool, workflow_id, run_id)
        .await?.ok_or_else(|| anyhow::anyhow!("run detail row"))?;
    assert_eq!(detail.snapshot["context"]["input"], body["inputData"]);
    assert_eq!(detail.snapshot["result"], json!({"value":"recovered"}));

    let records = journal::read(&storage.pool, key)
        .await?;
    assert_eq!(records.len(), 3);
    assert_eq!(
        records
            .iter()
            .filter(|record| record["type"] == "started")
            .count(),
        1
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record["type"] == "completed")
            .count(),
        1
    );
    assert_eq!(records[2]["type"], "completed");
    assert_eq!(records[2]["index"], 0);
    assert_eq!(records[2]["output"], json!({"value":"recovered"}));
    assert_eq!(
        replay::inspect(&records).map_err(anyhow::Error::msg)?["status"],
        "success"
    );
    stop_tx.send(true)?;
    tokio::time::timeout(Duration::from_secs(2), supervisor)
        .await??;
    drop(db);
    Ok(())
}
