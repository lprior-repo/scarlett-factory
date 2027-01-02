use super::super::super::agent_subscribe::ThreadRunGuard;
use super::super::ProjectReads;
use super::{Cursor, MAX_SNAPSHOT_BYTES, WORKFLOW};
use axum::{http::HeaderMap, response::Response};
use scarlett_runtime::pg::memory_api::MemoryScope;
use scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_STREAM;
use serde_json::{Value, json};
use sqlx::PgPool;

const LEASE_MS: i64 = 15_000;

#[derive(Debug, thiserror::Error)]
pub(in crate::units) enum ClaimError {
    #[error("No suspended run")]
    Missing,
    #[error("Thread belongs to a different resource")]
    ForeignThread,
    #[error("Tool call is not pending approval")]
    Conflict,
    #[error("{RESUME_UNCERTAIN}")]
    ResumeUncertain,
    #[error("Could not reserve the native run")]
    Admission(Box<Response>),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

pub(in crate::units) async fn abort_approval(
    pool: &PgPool,
    owner: &str,
    agent: &str,
    run_id: Option<&str>,
    thread_id: Option<&str>,
    resource_id: Option<&str>,
    tenant: &MemoryScope,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot
           SET snapshot=(snapshot - 'claimExpiresAt' - 'executionOwner')
                       || '{"status":"aborted","claim":null}'::jsonb,
               "updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND snapshot->>'owner'=$2 AND snapshot->>'agentId'=$3
             AND snapshot->>'status' IN ('suspended','resuming','retryable')
             AND NOT snapshot ? 'executionStarted'
             AND ($4::text IS NULL OR run_id=$4)
             AND ($5::text IS NULL OR COALESCE(snapshot#>>'{input,memory,thread,id}',
                   snapshot#>>'{input,memory,thread}')=$5)
             AND ($6::text IS NULL OR "resourceId"=$6)
             AND snapshot->>'orgId'=$7 AND snapshot->>'projectId'=$8"#,
    )
    .bind(WORKFLOW)
    .bind(owner)
    .bind(agent)
    .bind(run_id)
    .bind(thread_id)
    .bind(resource_id)
    .bind(tenant.org_id())
    .bind(tenant.project_id().to_string())
    .execute(pool)
    .await?;
    Ok(())
}

pub(in crate::units) async fn claim(
    pool: &PgPool,
    owner: &str,
    agent: &str,
    body: &Value,
    approved: bool,
    tenant: &MemoryScope,
) -> Result<Cursor, ClaimError> {
    claim_for(pool, owner, agent, body, Some(approved), None, tenant)
        .await
        .map(|(state, _)| state)
}

pub(super) async fn claim_for(
    pool: &PgPool,
    owner: &str,
    agent: &str,
    body: &Value,
    approved: Option<bool>,
    native: Option<(Option<bool>, &ProjectReads, &HeaderMap)>,
    tenant: &MemoryScope,
) -> Result<(Cursor, Option<ThreadRunGuard>), ClaimError> {
    let run_id = body["runId"].as_str();
    let thread = body["threadId"]
        .as_str()
        .or_else(|| body.pointer("/memory/thread/id").and_then(Value::as_str))
        .or_else(|| body.pointer("/memory/thread").and_then(Value::as_str));
    let resource = body["resourceId"]
        .as_str()
        .or_else(|| body.pointer("/memory/resource").and_then(Value::as_str));
    let call_id = body["toolCallId"].as_str();
    let mut tx = pool.begin().await?;
    if thread.is_some() && resource.is_some() {
        let current = sqlx::query_scalar::<_, String>(
            r#"SELECT "resourceId" FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3 FOR SHARE"#,
        )
        .bind(thread)
        .bind(tenant.org_id())
        .bind(tenant.project_id())
        .fetch_optional(&mut *tx)
        .await?;
        if current.as_deref().is_some_and(|id| Some(id) != resource) {
            return Err(ClaimError::ForeignThread);
        }
    }
    let mut rows=sqlx::query_scalar::<_,sqlx::types::Json<Cursor>>(r#"SELECT snapshot FROM public.scarlett_workflow_snapshot
 WHERE workflow_name=$1 AND snapshot->>'owner'=$2 AND snapshot->>'agentId'=$3 AND snapshot->>'status' IN ('suspended','resuming','retryable')
 AND ($4::text IS NULL OR run_id=$4) AND ($5::text IS NULL OR COALESCE(snapshot#>>'{input,memory,thread,id}',snapshot#>>'{input,memory,thread}')=$5)
 AND ($6::text IS NULL OR "resourceId"=$6)
 AND ($4 IS NOT NULL OR snapshot->'calls' @> jsonb_build_array(jsonb_build_object('toolCallId',$7::text)))
 AND snapshot->>'orgId'=$8 AND snapshot->>'projectId'=$9
 ORDER BY run_id LIMIT 2 FOR UPDATE"#).bind(WORKFLOW).bind(owner).bind(agent).bind(run_id).bind(thread).bind(resource).bind(call_id).bind(tenant.org_id()).bind(tenant.project_id().to_string()).fetch_all(&mut *tx).await?;
    let mut state = rows.pop().ok_or(ClaimError::Missing)?.0;
    let mode_matches = match native {
        Some((stream, _, _)) => state.network.is_none() && stream.is_none_or(|mode| state.stream == mode),
        None => state.stream && state.network.is_some(),
    };
    if !rows.is_empty() || !mode_matches {
        return Err(ClaimError::Conflict);
    }
    if native.is_some() {
        check_native_thread(&mut tx, &state, tenant).await?;
    }
    let mut interrupted = None;
    if state.status == "resuming" {
        let restored = take_over(&mut tx, &state, tenant).await?;
        interrupted = Some(state.calls);
        state = restored;
    } else if state.status == "suspended" {
        sqlx::query(
            r#"UPDATE public.scarlett_workflow_snapshot
               SET snapshot=snapshot || jsonb_build_object('status','suspended',
                   'epoch',COALESCE((snapshot->>'epoch')::int,0)+1),
                   "updatedAt"=now(),"updatedAtZ"=now()
               WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'owner'=$3
                 AND snapshot->>'agentId'=$4 AND snapshot->>'orgId'=$5
                 AND snapshot->>'projectId'=$6 AND snapshot->>'status' IN ('running','aborted')"#,
        )
        .bind(NATIVE_AGENT_STREAM)
        .bind(&state.run_id)
        .bind(owner)
        .bind(agent)
        .bind(tenant.org_id())
        .bind(tenant.project_id().to_string())
        .execute(&mut *tx)
        .await?;
    }
    if state.status != "suspended" {
        return Err(ClaimError::Conflict);
    }
    let index = if let Some(id) = call_id {
        state.calls.iter().position(|c| c["toolCallId"] == id)
    } else if state.pending().count() == 1 {
        state
            .calls
            .iter()
            .position(|c| c["requiresApproval"] == true && c["approved"].is_null())
    } else {
        None
    }
    .ok_or(ClaimError::Conflict)?;
    if state.calls[index]["executionUncertain"] == true {
        return Err(ClaimError::ResumeUncertain);
    }
    let saved = interrupted.as_ref().and_then(|calls| calls.get(index));
    let previous = saved.and_then(|call| call["approved"].as_bool());
    if let (Some(before), Some(after)) = (previous, approved)
        && before != after
    {
        return Err(ClaimError::Conflict);
    }
    let approved = approved.or(previous).ok_or(ClaimError::Conflict)?;
    if native.is_some() {
        super::bind_legacy_calls(&state.run_id, state.round, &mut state.calls);
        let binding = &state.calls[index]["approvalBinding"];
        match body.get("approvalBinding") {
            Some(provided) if binding.is_object() && provided == binding => (),
            None if previous.is_some() => (),
            _ => return Err(ClaimError::Conflict),
        }
    }
    let call = &mut state.calls[index];
    if call["requiresApproval"] != true || !call["approved"].is_null() {
        return Err(ClaimError::Conflict);
    }
    if !approved && call.get("executionResult").is_some() {
        return Err(ClaimError::Conflict);
    }
    call["approved"] = approved.into();
    if !approved {
        call["reason"] = saved
            .and_then(|prior| prior.get("reason"))
            .or_else(|| body.get("reason"))
            .or_else(|| body.pointer("/resumeData/reason"))
            .cloned()
            .unwrap_or_default();
    }
    let mut reservation = None;
    if state.pending().next().is_none() {
        if let Some((_, storage, headers)) = native {
            let model = state.input["model"].as_str().ok_or(ClaimError::Conflict)?;
            reservation = Some(
                super::super::queue::direct_in(
                    storage,
                    &mut tx,
                    tenant,
                    agent,
                    &state.input,
                    &state.run_id,
                    model,
                    headers,
                )
                .await
                .map_err(|response| ClaimError::Admission(Box::new(response)))?,
            );
        }
        state.status = "resuming".into();
        state.claim = Some(uuid::Uuid::new_v4().to_string());
    }
    let snapshot = state.snapshot_in(tenant)?;
    let rollback_index = state.claim.is_some().then(|| index.to_string());
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot
           SET snapshot=CASE WHEN $4::text IS NULL THEN $3::jsonb ELSE
               $3::jsonb || jsonb_build_object('rollbackIndex',$4::text,
                 'rollbackCall',snapshot#>ARRAY['calls',$4::text],'claimExpiresAt',
                 floor(extract(epoch FROM clock_timestamp())*1000)::bigint+$5::bigint) END,
               "updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'status'='suspended'
             AND snapshot->>'orgId'=$6 AND snapshot->>'projectId'=$7"#,
    )
    .bind(WORKFLOW)
    .bind(&state.run_id)
    .bind(sqlx::types::Json(snapshot))
    .bind(rollback_index)
    .bind(LEASE_MS)
    .bind(tenant.org_id())
    .bind(tenant.project_id().to_string())
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(ClaimError::Conflict);
    }
    tx.commit().await?;
    Ok((state, reservation))
}

pub(super) async fn restore_before_execution(
    pool: &PgPool,
    run_id: &str,
    claim: Option<&str>,
    tenant: &MemoryScope,
) -> Result<(), sqlx::Error> {
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot
           SET snapshot=jsonb_set(snapshot - 'rollbackIndex' - 'rollbackCall' - 'claimExpiresAt',
                       ARRAY['calls',snapshot->>'rollbackIndex'],snapshot->'rollbackCall')
                       || '{"status":"suspended","claim":null}'::jsonb,
               "updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3
             AND snapshot->>'status'='resuming' AND snapshot ? 'rollbackCall'
             AND NOT snapshot ? 'executionStarted'
             AND snapshot->>'orgId'=$4 AND snapshot->>'projectId'=$5"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(claim)
    .bind(tenant.org_id())
    .bind(tenant.project_id().to_string())
    .execute(pool)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(sqlx::Error::Protocol(
            "Could not restore the pending approval decision".into(),
        ));
    }
    Ok(())
}

async fn check_native_thread(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    state: &Cursor,
    tenant: &MemoryScope,
) -> Result<(), ClaimError> {
    let thread = state
        .input
        .pointer("/memory/thread/id")
        .and_then(Value::as_str)
        .or_else(|| {
            state
                .input
                .pointer("/memory/thread")
                .and_then(Value::as_str)
        });
    let resource = state
        .input
        .pointer("/memory/resource")
        .and_then(Value::as_str);
    let (Some(thread), Some(resource)) = (thread, resource) else {
        return Ok(());
    };
    let owner = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "resourceId" FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3 FOR SHARE"#,
    )
    .bind(thread)
    .bind(tenant.org_id())
    .bind(tenant.project_id())
    .fetch_optional(&mut **tx)
    .await?;
    match owner {
        Some(Some(owner)) if owner == resource => Ok(()),
        None if super::super::memory::read_only_requested(&state.input["memory"], &Value::Null) => {
            Ok(())
        }
        _ => Err(ClaimError::ForeignThread),
    }
}

pub(in crate::units) const RESUME_UNCERTAIN: &str = "This run was interrupted or is still being processed. The approved tool may have taken effect.";

/// Whether a claimed run has an uncertain outcome for an observer.
pub(in crate::units) async fn resume_uncertain(
    pool: &PgPool,
    agent_id: &str,
    run_id: &str,
    owner: &str,
    tenant: &MemoryScope,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_snapshot
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'agentId'=$3
             AND snapshot->>'owner'=$4 AND snapshot->>'status'='resuming'
             AND (NOT snapshot ? 'rollbackCall'
               OR NOT snapshot ? 'claimExpiresAt'
               OR (snapshot ? 'executionStarted' AND EXISTS (
                 SELECT 1 FROM jsonb_array_elements(snapshot->'calls') AS call
                 WHERE call ? 'executionResult'))
               OR (snapshot ? 'executionStarted' AND (snapshot->>'claimExpiresAt')::bigint
                 <= floor(extract(epoch FROM clock_timestamp())*1000)::bigint))
             AND snapshot->>'orgId'=$5 AND snapshot->>'projectId'=$6)"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(agent_id)
    .bind(owner)
    .bind(tenant.org_id())
    .bind(tenant.project_id().to_string())
    .fetch_one(pool)
    .await
}

/// Atomically claims execution and replaces the request's token with a per-Gate-instance token.
/// The single conditional update is the dispatch fence: only one request can observe no execution
/// owner under its token, and takeover or a competing holder invalidates that token before dispatch.
pub(in crate::units) async fn mark_execution_started(
    pool: &PgPool,
    run_id: &str,
    token: &str,
    tenant: &MemoryScope,
) -> Result<String, sqlx::Error> {
    let execution_token = uuid::Uuid::new_v4().to_string();
    let changed = sqlx::query_scalar::<_, String>(
        r#"UPDATE public.scarlett_workflow_snapshot
           SET snapshot=snapshot || jsonb_build_object(
                 'executionStarted',true,'executionOwner',$4::text,
                 'claim',$4::text,
                 'claimExpiresAt',floor(extract(epoch FROM clock_timestamp())*1000)::bigint+$5::bigint),
               "updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3
             AND snapshot->>'status'='resuming'
             AND NOT snapshot ? 'executionStarted'
             AND NOT snapshot ? 'executionOwner'
             AND (snapshot->>'claimExpiresAt')::bigint > floor(extract(epoch FROM clock_timestamp())*1000)::bigint
             AND snapshot->>'orgId'=$6 AND snapshot->>'projectId'=$7
           RETURNING snapshot->>'claim'"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(token)
    .bind(&execution_token)
    .bind(LEASE_MS)
    .bind(tenant.org_id())
    .bind(tenant.project_id().to_string())
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| {
        sqlx::Error::Protocol(
            "The approval claim was taken over or execution already started".into(),
        )
    })?;
    Ok(changed)
}

pub(in crate::units) async fn renew_execution(
    pool: &PgPool,
    run_id: &str,
    token: &str,
    tenant: &MemoryScope,
) -> Result<(), sqlx::Error> {
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot
           SET snapshot=snapshot || jsonb_build_object('executionStarted',true,'claimExpiresAt',
                 floor(extract(epoch FROM clock_timestamp())*1000)::bigint+$4::bigint),
               "updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3
             AND snapshot->>'status'='resuming' AND snapshot->>'executionOwner'=$3
             AND (snapshot->>'claimExpiresAt')::bigint > floor(extract(epoch FROM clock_timestamp())*1000)::bigint
             AND snapshot->>'orgId'=$5 AND snapshot->>'projectId'=$6"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(token)
    .bind(LEASE_MS)
    .bind(tenant.org_id())
    .bind(tenant.project_id().to_string())
    .execute(pool)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(sqlx::Error::Protocol(
            "Approval execution lease is no longer owned by this run".into(),
        ));
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum TakeOver {
    Restore { execution_uncertain: bool },
    Uncertain,
    Live,
}

fn take_over_decision(
    execution_started: bool,
    has_execution_result: bool,
    has_expiry: bool,
    has_rollback: bool,
    live: bool,
) -> TakeOver {
    if !has_expiry || !has_rollback || (execution_started && has_execution_result) {
        return TakeOver::Uncertain;
    }
    if live {
        return TakeOver::Live;
    }
    TakeOver::Restore {
        execution_uncertain: execution_started,
    }
}

async fn take_over(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    state: &Cursor,
    tenant: &MemoryScope,
) -> Result<Cursor, ClaimError> {
    let (execution_started, has_result, has_expiry, has_rollback, live) =
        sqlx::query_as::<_, (bool, bool, bool, bool, bool)>(
            r#"SELECT snapshot ? 'executionStarted',
                      EXISTS (SELECT 1 FROM jsonb_array_elements(snapshot->'calls') AS call
                              WHERE call ? 'executionResult'),
                      snapshot ? 'claimExpiresAt',
                      snapshot ? 'rollbackCall',
                      COALESCE((snapshot->>'claimExpiresAt')::bigint
                        > floor(extract(epoch FROM clock_timestamp())*1000)::bigint,false)
               FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2
                 AND snapshot->>'orgId'=$3 AND snapshot->>'projectId'=$4"#,
        )
        .bind(WORKFLOW)
        .bind(&state.run_id)
        .bind(tenant.org_id())
        .bind(tenant.project_id().to_string())
        .fetch_one(&mut **tx)
        .await?;
    let execution_uncertain = match take_over_decision(
        execution_started,
        has_result,
        has_expiry,
        has_rollback,
        live,
    ) {
        TakeOver::Uncertain => return Err(ClaimError::ResumeUncertain),
        TakeOver::Live => return Err(ClaimError::Conflict),
        TakeOver::Restore {
            execution_uncertain,
        } => execution_uncertain,
    };
    let journal = sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot
           SET snapshot=jsonb_set(snapshot || jsonb_build_object(
                 'epoch',COALESCE((snapshot->>'epoch')::int,0)+1),
                 '{status}','"suspended"'::jsonb),
               "updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'owner'=$3
             AND snapshot->>'agentId'=$4
             AND snapshot->>'status' IN ('running','suspended','aborted','resuming')
             AND snapshot->>'orgId'=$5 AND snapshot->>'projectId'=$6"#,
    )
    .bind(NATIVE_AGENT_STREAM)
    .bind(&state.run_id)
    .bind(&state.owner)
    .bind(&state.agent_id)
    .bind(tenant.org_id())
    .bind(tenant.project_id().to_string())
    .execute(&mut **tx)
    .await?;
    if journal.rows_affected() != 1 {
        return Err(ClaimError::Conflict);
    }
    let restored = sqlx::query_scalar::<_, sqlx::types::Json<Cursor>>(
        r#"UPDATE public.scarlett_workflow_snapshot
           SET snapshot=CASE WHEN $6::bool THEN
                 jsonb_set(jsonb_set(snapshot - 'rollbackIndex' - 'rollbackCall' - 'claimExpiresAt'
                                      - 'executionStarted' - 'executionOwner',
                       ARRAY['calls',snapshot->>'rollbackIndex'],snapshot->'rollbackCall'),
                       ARRAY['calls',snapshot->>'rollbackIndex','executionUncertain'],'true'::jsonb)
               ELSE
                 jsonb_set(snapshot - 'rollbackIndex' - 'rollbackCall' - 'claimExpiresAt'
                                      - 'executionStarted' - 'executionOwner',
                       ARRAY['calls',snapshot->>'rollbackIndex'],snapshot->'rollbackCall' ||
                         CASE WHEN snapshot#>ARRAY['calls',snapshot->>'rollbackIndex','executionResult'] IS NULL
                           THEN '{}'::jsonb ELSE jsonb_build_object('executionResult',
                             snapshot#>ARRAY['calls',snapshot->>'rollbackIndex','executionResult']) END)
               END || '{"status":"suspended","claim":null}'::jsonb,
               "updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2
             AND snapshot->>'claim'=$3 AND snapshot->>'status'='resuming'
             AND snapshot->>'orgId'=$4 AND snapshot->>'projectId'=$5
           RETURNING snapshot"#,
    )
    .bind(WORKFLOW)
    .bind(&state.run_id)
    .bind(state.claim.as_deref())
    .bind(tenant.org_id())
    .bind(tenant.project_id().to_string())
    .bind(execution_uncertain)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ClaimError::Conflict)?;
    Ok(restored.0)
}

pub(in crate::units) async fn persist_network_executed(
    pool: &PgPool,
    run_id: &str,
    token: &str,
    call_id: &str,
    tool_name: &str,
    result: &Result<Value, String>,
    tenant: &MemoryScope,
) -> Result<(), sqlx::Error> {
    let result = match result {
        Ok(value) => json!({"ok":true,"value":value}),
        Err(error) => json!({"ok":false,"error":error}),
    };
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot
           SET snapshot=jsonb_set(snapshot,'{calls,0,executionResult}',$6::jsonb) - 'executionStarted',
               "updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3
             AND snapshot->>'status'='resuming' AND snapshot->>'executionOwner'=$3
             AND snapshot->>'executionStarted'='true' AND snapshot#>>'{calls,0,approved}'='true'
             AND snapshot#>>'{calls,0,toolCallId}'=$4 AND snapshot#>>'{calls,0,toolName}'=$5
             AND snapshot#>'{calls,0,executionResult}' IS NULL
             AND octet_length(jsonb_set(snapshot,'{calls,0,executionResult}',$6::jsonb)::text) <= $7
             AND snapshot->>'orgId'=$8 AND snapshot->>'projectId'=$9"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(token)
    .bind(call_id)
    .bind(tool_name)
    .bind(result)
    .bind(MAX_SNAPSHOT_BYTES as i64)
    .bind(tenant.org_id())
    .bind(tenant.project_id().to_string())
    .execute(pool)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(sqlx::Error::Protocol(
            "Network tool result could not be persisted under the active claim".into(),
        ));
    }
    Ok(())
}

pub(in crate::units) async fn release<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    run_id: &str,
    token: &str,
    tenant: &MemoryScope,
) -> Result<(), sqlx::Error> {
    let changed = sqlx::query("DELETE FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3 AND snapshot->>'status'='resuming' AND snapshot->>'orgId'=$4 AND snapshot->>'projectId'=$5").bind(WORKFLOW).bind(run_id).bind(token).bind(tenant.org_id()).bind(tenant.project_id().to_string()).execute(executor).await?;
    if changed.rows_affected() != 1 {
        return Err(sqlx::Error::Protocol(
            "Active approval checkpoint no longer matches the claim".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{TakeOver, take_over_decision};

    #[test]
    fn expired_claim_without_execution_restores_pending() {
        assert_eq!(
            take_over_decision(false, false, true, true, false),
            TakeOver::Restore {
                execution_uncertain: false
            }
        );
    }

    #[test]
    fn expired_claim_after_restart_with_started_tool_restores_flagged() {
        assert_eq!(
            take_over_decision(true, false, true, true, false),
            TakeOver::Restore {
                execution_uncertain: true
            }
        );
    }

    #[test]
    fn live_claim_stays_conflict() {
        assert_eq!(
            take_over_decision(false, false, true, true, true),
            TakeOver::Live
        );
    }

    #[test]
    fn persisted_execution_result_stays_uncertain() {
        assert_eq!(
            take_over_decision(true, true, true, true, false),
            TakeOver::Uncertain
        );
    }

    #[test]
    fn claim_without_expiry_stays_uncertain() {
        assert_eq!(
            take_over_decision(false, false, false, true, false),
            TakeOver::Uncertain
        );
    }
}

#[cfg(test)]
#[path = "claims-tests.rs"]
mod db_tests;
