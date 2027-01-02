use super::{ClaimError, Cursor, take_over};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::pg::memory_api::MemoryScope;
use scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_STREAM;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::error::Error;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const WORKFLOW: &str = "native-agent-generate-approval";
const ORG: &str = "claims-org";
const OWNER: &str = "owner-1";
const AGENT: &str = "code";

#[path = "recovery-tests.rs"]
mod recovery;

async fn fixture() -> TestResult<(ReplayDb, PgPool, MemoryScope)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS public.scarlett_workflow_snapshot (\
             workflow_name text NOT NULL, run_id text NOT NULL, \
             \"resourceId\" text, snapshot jsonb NOT NULL, \
             \"createdAt\" timestamp without time zone NOT NULL, \
             \"updatedAt\" timestamp without time zone NOT NULL, \
             \"createdAtZ\" timestamp with time zone DEFAULT now(), \
             \"updatedAtZ\" timestamp with time zone DEFAULT now())",
    )
    .execute(&pool)
    .await?;
    Ok((db, pool, MemoryScope::new(ORG, Uuid::new_v4())))
}

fn pending_call() -> Value {
    json!({"toolCallId":"call-1","toolName":"shell","requiresApproval":true,"approved":null,"arguments":{}})
}

fn snapshot(
    run_id: &str,
    project_id: Uuid,
    expiry_offset_ms: i64,
    started: bool,
    has_result: bool,
) -> Value {
    let mut call = pending_call();
    call["approved"] = json!(true);
    if has_result {
        call["executionResult"] = json!({"ok":true,"value":"ran"});
    }
    let mut snap = json!({
        "owner": OWNER, "agentId": AGENT, "runId": run_id,
        "input": {"model":"test-model"}, "stream": true, "round": 0,
        "wire": {}, "response": {}, "calls": [call],
        "text": "", "positions": [], "protected": [],
        "status": "resuming", "claim": "claim-token",
        "orgId": ORG, "projectId": project_id.to_string(),
        "rollbackIndex": "0", "rollbackCall": pending_call(),
        "claimExpiresAt": expiry_offset_ms,
    });
    if started {
        snap["executionStarted"] = json!(true);
        snap["executionOwner"] = json!("claim-token");
    }
    snap
}

async fn seed(
    pool: &PgPool,
    tenant: &MemoryScope,
    run_id: &str,
    expiry_offset_ms: i64,
    started: bool,
    has_result: bool,
    journal_status: &str,
) -> TestResult<Cursor> {
    let snap = snapshot(
        run_id,
        tenant.project_id(),
        expiry_offset_ms,
        started,
        has_result,
    );
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_snapshot
           (workflow_name, run_id, snapshot, "createdAt", "updatedAt")
           VALUES ($1, $2, $3, now(), now())"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(snap.clone())
    .execute(pool)
    .await?;
    let journal = json!({
        "owner": OWNER, "agentId": AGENT, "runId": run_id,
        "status": journal_status, "epoch": 0,
        "orgId": ORG, "projectId": tenant.project_id().to_string(),
    });
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_snapshot
           (workflow_name, run_id, snapshot, "createdAt", "updatedAt")
           VALUES ($1, $2, $3, now(), now())"#,
    )
    .bind(NATIVE_AGENT_STREAM)
    .bind(run_id)
    .bind(journal)
    .execute(pool)
    .await?;
    let mut state: Cursor = serde_json::from_value(snap)?;
    state.claim = Some("claim-token".to_owned());
    Ok(state)
}

async fn stored(pool: &PgPool, workflow: &str, run_id: &str) -> TestResult<Value> {
    let row: Value = sqlx::query_scalar(
        "SELECT snapshot FROM public.scarlett_workflow_snapshot \
         WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(workflow)
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

fn expired() -> Result<i64, &'static str> {
    Ok((std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "clock before epoch")?
        .as_millis() as i64)
        - 60_000)
}

fn live() -> Result<i64, &'static str> {
    Ok((std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "clock before epoch")?
        .as_millis() as i64)
        + 60_000)
}

#[tokio::test]
async fn expired_started_claim_without_result_restores_flagged_uncertain() -> TestResult {
    let (_db, pool, tenant) = fixture().await?;
    let run_id = "run-started";
    let state = seed(&pool, &tenant, run_id, expired()?, true, false, "running").await?;
    let restored = {
        let mut tx = pool.begin().await?;
        let restored = take_over(&mut tx, &state, &tenant)
            .await
            .map_err(|_| "approval take over failed")?;
        tx.commit().await?;
        restored
    };
    assert_eq!(restored.status, "suspended");
    assert_eq!(restored.claim, None);
    assert_eq!(restored.calls[0]["executionUncertain"], json!(true));
    assert_eq!(restored.calls[0]["approved"], Value::Null);
    let row = stored(&pool, WORKFLOW, run_id).await?;
    assert_eq!(row["status"], json!("suspended"));
    assert_eq!(row["claim"], Value::Null);
    assert_eq!(row["calls"][0]["executionUncertain"], json!(true));
    assert!(row.get("executionStarted").is_none());
    assert!(row.get("claimExpiresAt").is_none());
    assert!(row.get("rollbackCall").is_none());
    Ok(())
}

#[tokio::test]
async fn expired_unstarted_claim_restores_without_flag() -> TestResult {
    let (_db, pool, tenant) = fixture().await?;
    let run_id = "run-unstarted";
    let state = seed(&pool, &tenant, run_id, expired()?, false, false, "running").await?;
    let restored = {
        let mut tx = pool.begin().await?;
        let restored = take_over(&mut tx, &state, &tenant)
            .await
            .map_err(|_| "approval take over failed")?;
        tx.commit().await?;
        restored
    };
    assert_eq!(restored.status, "suspended");
    assert!(restored.calls[0].get("executionUncertain").is_none());
    let row = stored(&pool, WORKFLOW, run_id).await?;
    assert_eq!(row["status"], json!("suspended"));
    assert!(row["calls"][0].get("executionUncertain").is_none());
    Ok(())
}

#[tokio::test]
async fn live_lease_takeover_conflicts_and_leaves_row() -> TestResult {
    let (_db, pool, tenant) = fixture().await?;
    let run_id = "run-live";
    let state = seed(&pool, &tenant, run_id, live()?, false, false, "running").await?;
    let result = {
        let mut tx = pool.begin().await?;
        let result = take_over(&mut tx, &state, &tenant).await;
        tx.rollback().await?;
        result
    };
    assert!(matches!(result, Err(ClaimError::Conflict)));
    let row = stored(&pool, WORKFLOW, run_id).await?;
    assert_eq!(row["status"], json!("resuming"));
    assert_eq!(row["claim"], json!("claim-token"));
    Ok(())
}

#[tokio::test]
async fn persisted_execution_result_refuses_second_run() -> TestResult {
    let (_db, pool, tenant) = fixture().await?;
    let run_id = "run-result";
    let state = seed(&pool, &tenant, run_id, expired()?, true, true, "running").await?;
    let result = {
        let mut tx = pool.begin().await?;
        let result = take_over(&mut tx, &state, &tenant).await;
        tx.rollback().await?;
        result
    };
    assert!(matches!(result, Err(ClaimError::ResumeUncertain)));
    let row = stored(&pool, WORKFLOW, run_id).await?;
    assert_eq!(row["status"], json!("resuming"));
    assert_eq!(row["claim"], json!("claim-token"));
    assert!(row["calls"][0].get("executionResult").is_some());
    Ok(())
}

#[tokio::test]
async fn resuming_stream_journal_does_not_block_takeover() -> TestResult {
    let (_db, pool, tenant) = fixture().await?;
    let run_id = "run-journal";
    let state = seed(&pool, &tenant, run_id, expired()?, false, false, "resuming").await?;
    let restored = {
        let mut tx = pool.begin().await?;
        let restored = take_over(&mut tx, &state, &tenant)
            .await
            .map_err(|_| "approval take over failed")?;
        tx.commit().await?;
        restored
    };
    assert_eq!(restored.status, "suspended");
    let journal = stored(&pool, NATIVE_AGENT_STREAM, run_id).await?;
    assert_eq!(journal["status"], json!("suspended"));
    assert_eq!(journal["epoch"], json!(1));
    Ok(())
}
