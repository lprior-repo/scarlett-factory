use super::super::{claim, mark_execution_started, persist_network_executed, renew_execution, resume_uncertain};
use super::*;
use crate::units::agent_generate::approval::Gate;
use crate::units::agents::{BuilderResolver, BuilderStore};
use scarlett_runtime::knowledge_context::KnowledgeExecutionContext;
use scarlett_runtime::turn::responses_tool_loop::Resolver;

#[tokio::test]
async fn native_saved_result_survives_restart_without_redispatch() -> TestResult {
    let (_db, pool, tenant) = fixture().await?;
    let id = "native-result";
    let state = seed(&pool, &tenant, id, live()?, false, false, "running").await?;
    let gate = Gate::new(&pool, OWNER, AGENT, id, "model", &state.input,
        &Value::Null, &[], Some(&state), &tenant).ok_or("no gate")?;
    gate.start_tool().await?;
    gate.persist_executed(0, "call-1", "shell", &Ok(json!("recorded"))).await?;
    expire(&pool, id).await?;
    let saved: Cursor = serde_json::from_value(stored(&pool, WORKFLOW, id).await?)?;
    let mut tx = pool.begin().await?;
    let mut restored = take_over(&mut tx, &saved, &tenant)
        .await
        .map_err(|_| "takeover refused")?;
    tx.commit().await?;
    assert!(gate.start_tool().await.is_err());
    restored.calls[0]["approved"] = json!(true);
    let replay = Gate::new(&pool, OWNER, AGENT, id, "model", &restored.input,
        &Value::Null, &[], Some(&restored), &tenant).ok_or("no replay gate")?;
    assert_eq!(replay.executed_result(0, "call-1", "shell"), Some(Ok(json!("recorded"))));
    Ok(())
}

async fn expire(pool: &PgPool, id: &str) -> TestResult {
    sqlx::query("UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot,'{claimExpiresAt}','0') WHERE workflow_name=$1 AND run_id=$2")
        .bind(WORKFLOW).bind(id).execute(pool).await?;
    Ok(())
}

async fn network(pool: &PgPool, tenant: &MemoryScope, id: &str) -> TestResult<Value> {
    seed(pool, tenant, id, live()?, false, false, "running").await?;
    sqlx::query("UPDATE public.scarlett_workflow_snapshot SET snapshot=snapshot || $3::jsonb WHERE workflow_name=$1 AND run_id=$2")
        .bind(WORKFLOW).bind(id)
        .bind(json!({"network":{"decision":{},"results":[],"tool":"shell"}}))
        .execute(pool).await?;
    Ok(json!({"runId":id,"toolCallId":"call-1"}))
}

#[tokio::test]
async fn interrupted_first_and_later_dispatches_never_replay() -> TestResult {
    let (_db, pool, tenant) = fixture().await?;
    for id in ["first", "later"] {
        let body = network(&pool, &tenant, id).await?;
        let token = mark_execution_started(&pool, id, "claim-token", &tenant).await?;
        if id == "later" {
            persist_network_executed(&pool, id, &token, "call-1", "shell", &Ok(json!(42)), &tenant).await?;
            renew_execution(&pool, id, &token, &tenant).await?;
        }
        expire(&pool, id).await?;
        assert!(resume_uncertain(&pool, AGENT, id, OWNER, &tenant).await?);
        for approved in [true, false] {
            assert!(matches!(claim(&pool, OWNER, AGENT, &body, approved, &tenant).await,
                Err(ClaimError::ResumeUncertain)));
        }
        assert!(renew_execution(&pool, id, &token, &tenant).await.is_err());
        let saved = stored(&pool, WORKFLOW, id).await?;
        assert_eq!(saved["executionOwner"], token);
        assert_eq!(saved["executionStarted"], true);
    }
    Ok(())
}

#[tokio::test]
async fn saved_result_survives_takeover_and_fences_old_owner() -> TestResult {
    let (_db, pool, tenant) = fixture().await?;
    let id = "saved";
    let body = network(&pool, &tenant, id).await?;
    let token = mark_execution_started(&pool, id, "claim-token", &tenant).await?;
    persist_network_executed(&pool, id, &token, "call-1", "shell", &Ok(json!(42)), &tenant).await?;
    expire(&pool, id).await?;
    assert!(!resume_uncertain(&pool, AGENT, id, OWNER, &tenant).await?);
    assert!(matches!(claim(&pool, OWNER, AGENT, &body, false, &tenant).await, Err(ClaimError::Conflict)));
    let state = claim(&pool, OWNER, AGENT, &body, true, &tenant)
        .await
        .map_err(|_| "claim refused")?;
    assert_eq!(state.calls[0]["executionResult"], json!({"ok":true,"value":42}));
    assert!(renew_execution(&pool, id, &token, &tenant).await.is_err());
    assert_eq!(stored(&pool, NATIVE_AGENT_STREAM, id).await?["epoch"], 1);
    Ok(())
}

#[tokio::test]
async fn expired_generate_and_stream_claims_cannot_dispatch() -> TestResult {
    let (_db, pool, tenant) = fixture().await?;
    let state = seed(&pool, &tenant, "expired", expired()?, false, false, "running").await?;
    let gate = Gate::new(&pool, OWNER, AGENT, "expired", "model", &state.input,
        &Value::Null, &[], Some(&state), &tenant).ok_or("no gate")?;
    assert!(gate.start_tool().await.is_err());
    let store = BuilderStore { pool: pool.clone(), browser: None, scope: None };
    let knowledge = KnowledgeExecutionContext::new(ORG, tenant.project_id());
    let resolver = BuilderResolver {
        registered: &["other"], builder: &store, approval: Some(&gate), task_tools: false,
        task_thread: None, task_scope: None, task_read_only: false, knowledge: &knowledge,
    };
    assert!(resolver.resolve_for_call(1, "next", "other", "not json").await.is_err());
    assert!(stored(&pool, WORKFLOW, "expired").await?.get("executionStarted").is_none());
    Ok(())
}

#[tokio::test]
async fn competing_decisions_repair_interrupted_suspension_once() -> TestResult {
    let (_db, pool, tenant) = fixture().await?;
    let id = "competing";
    let body = network(&pool, &tenant, id).await?;
    super::super::restore_before_execution(&pool, id, Some("claim-token"), &tenant).await?;
    let (yes, no) = tokio::join!(claim(&pool, OWNER, AGENT, &body, true, &tenant),
        claim(&pool, OWNER, AGENT, &body, false, &tenant));
    let winner = match (yes, no) {
        (Ok(_), Err(ClaimError::Conflict)) => true,
        (Err(ClaimError::Conflict), Ok(_)) => false,
        _ => return Err("expected exactly one decision".into()),
    };
    assert_eq!(stored(&pool, WORKFLOW, id).await?["calls"][0]["approved"], winner);
    let journal = stored(&pool, NATIVE_AGENT_STREAM, id).await?;
    assert_eq!(journal["status"], "suspended");
    assert_eq!(journal["epoch"], 1);
    Ok(())
}
