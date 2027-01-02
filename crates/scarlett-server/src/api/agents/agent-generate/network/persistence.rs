use super::*;

pub(super) async fn restore_claimed_cursor(
    pool: &sqlx::PgPool,
    state: &super::super::approval::Cursor,
    tenant: &scarlett_runtime::pg::memory_api::MemoryScope,
) -> Result<(), sqlx::Error> {
    let Some(claim) = state.claim.as_deref() else {
        return Ok(());
    };
    if state.status != "resuming" || state.network.is_none() || state.calls.len() != 1 {
        return Err(sqlx::Error::Protocol(
            "Claimed network approval has an invalid recovery snapshot".into(),
        ));
    }
    let mut snapshot =
        serde_json::to_value(state).map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
    let Some(call) = snapshot["calls"]
        .as_array_mut()
        .and_then(|calls| calls.first_mut())
    else {
        return Err(sqlx::Error::Protocol(
            "Claimed network approval has no recoverable call".into(),
        ));
    };
    if !call["approved"].is_boolean() {
        return Err(sqlx::Error::Protocol(
            "Claimed network approval has no decision to restore".into(),
        ));
    }
    call["approved"] = Value::Null;
    if let Some(call) = call.as_object_mut() {
        call.remove("reason");
    }
    snapshot["status"] = Value::String("suspended".into());
    snapshot["claim"] = Value::Null;
    snapshot["orgId"] = json!(tenant.org_id());
    snapshot["projectId"] = json!(tenant.project_id().to_string());
    let snapshot_object = snapshot
        .as_object_mut()
        .ok_or_else(|| sqlx::Error::Protocol("Claimed network approval is not an object".into()))?;
    for field in [
        "rollbackIndex",
        "rollbackCall",
        "claimExpiresAt",
        "executionStarted",
        "executionOwner",
    ] {
        snapshot_object.remove(field);
    }
    let mut tx = pool.begin().await?;
    let changed = sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot SET snapshot=$4,"updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3
             AND snapshot->>'status'='resuming' AND NOT snapshot ? 'executionStarted'
             AND snapshot->>'orgId'=$5 AND snapshot->>'projectId'=$6"#,
    )
    .bind(super::super::approval::WORKFLOW)
    .bind(&state.run_id)
    .bind(claim)
    .bind(sqlx::types::Json(snapshot))
    .bind(tenant.org_id())
    .bind(tenant.project_id().to_string())
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(sqlx::Error::Protocol(
            "Claimed network approval changed before recovery".into(),
        ));
    }
    let journal_changed = sqlx::query(
        r#"UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(jsonb_set(snapshot,'{status}','"suspended"'::jsonb),'{epoch}',to_jsonb(COALESCE((snapshot->>'epoch')::int,0)+1)),"updatedAt"=now(),"updatedAtZ"=now()
           WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'owner'=$3
             AND snapshot->>'agentId'=$4 AND snapshot->>'status' IN ('running','suspended','aborted')
             AND snapshot->>'orgId'=$6 AND snapshot->>'projectId'=$7
             AND NOT EXISTS (SELECT 1 FROM public.scarlett_workflow_snapshot AS approval
               WHERE approval.workflow_name=$5 AND approval.run_id=$2
                 AND approval.snapshot->>'orgId'=$6 AND approval.snapshot->>'projectId'=$7
                 AND approval.snapshot->>'status'='resuming'
                 AND approval.snapshot ? 'executionStarted')"#,
    )
    .bind("native-agent-stream")
    .bind(&state.run_id)
    .bind(&state.owner)
    .bind(&state.agent_id)
    .bind(super::super::approval::WORKFLOW)
    .bind(tenant.org_id())
    .bind(tenant.project_id().to_string())
    .execute(&mut *tx)
    .await?;
    if journal_changed.rows_affected() != 1 {
        return Err(sqlx::Error::Protocol(
            "Network journal changed before approval recovery".into(),
        ));
    }
    if let Err(error) = tx.commit().await {
        let cursor_status = sqlx::query_scalar::<_, String>(
            "SELECT snapshot->>'status' FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'owner'=$3 AND snapshot->>'agentId'=$4 AND snapshot->>'orgId'=$5 AND snapshot->>'projectId'=$6",
        )
        .bind(super::super::approval::WORKFLOW)
        .bind(&state.run_id)
        .bind(&state.owner)
        .bind(&state.agent_id)
        .bind(tenant.org_id())
        .bind(tenant.project_id().to_string())
        .fetch_optional(pool)
        .await?;
        let journal_status = sqlx::query_scalar::<_, String>(
            "SELECT snapshot->>'status' FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'owner'=$3 AND snapshot->>'agentId'=$4 AND snapshot->>'orgId'=$5 AND snapshot->>'projectId'=$6",
        )
        .bind("native-agent-stream")
        .bind(&state.run_id)
        .bind(&state.owner)
        .bind(&state.agent_id)
        .bind(tenant.org_id())
        .bind(tenant.project_id().to_string())
        .fetch_optional(pool)
        .await?;
        if cursor_status.as_deref() != Some("suspended")
            || journal_status.as_deref() != Some("suspended")
        {
            return Err(error);
        }
    }
    Ok(())
}

pub(super) async fn persist_events(network: &mut Network, status: &str) -> Result<String, sqlx::Error> {
    let mut frame = String::new();
    for event in &network.events {
        stream::event(&mut frame, event.clone());
    }
    persist_frame(network, &frame, status).await
}

pub(super) async fn persist_frame(
    network: &mut Network,
    frame: &str,
    status: &str,
) -> Result<String, sqlx::Error> {
    let Some(journal) = network.journal.as_ref() else {
        return Ok(frame.to_owned());
    };
    let plan = journal.prepare_append(frame, status)?;
    let saved_frame = plan.frame().to_owned();
    let truncated = plan.is_truncated();
    let mut tx = network.storage.pool.begin().await?;
    journal.append_in(&mut tx, &plan).await?;
    if !truncated && let Some(cursor) = network.pending_cursor.as_ref() {
        cursor
            .persist(
                &mut *tx,
                network
                    .execution_claim
                    .as_deref()
                    .or(network.approval_claim.as_deref()),
                &network.scope,
            )
            .await?;
    }
    if !truncated && let Some(text) = network.terminal_memory.as_deref() {
        memory::append_network_in(
            &mut tx,
            &network.scope,
            &network.thread,
            &network.resource,
            "assistant",
            text,
        )
        .await
        .map_err(|error| match error {
            scarlett_runtime::pg::scarlett_memory::MemoryError::Database(error) => error,
            other => sqlx::Error::Protocol(other.to_string()),
        })?;
    }
    if let Some(claim) = network
        .execution_claim
        .as_deref()
        .or(network.approval_claim.as_deref())
        && status != "running"
        && (status != "suspended" || truncated)
        && !network.execution_unresolved
    {
        super::super::approval::release(&mut *tx, &network.run_id, claim, &network.scope).await?;
    }
    if let Err(error) = tx.commit().await {
        let committed = sqlx::query_as::<_, (String, i32)>(
            "SELECT snapshot->>'status', (snapshot->>'count')::int FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'owner'=$3 AND snapshot->>'agentId'=$4 AND snapshot->>'orgId'=$5 AND snapshot->>'projectId'=$6",
        )
        .bind("native-agent-stream")
        .bind(&network.run_id)
        .bind(&network.auth.user_id)
        .bind(&network.agent_id)
        .bind(network.scope.org_id())
        .bind(network.scope.project_id().to_string())
        .fetch_optional(&network.storage.pool)
        .await?;
        let journal_committed = committed.as_ref().is_some_and(|(saved_status, count)| {
            saved_status == plan.status() && *count == plan.next_index()
        });
        let cursor_committed = if network.execution_unresolved
            && let Some(claim) = network
                .execution_claim
                .as_deref()
                .or(network.approval_claim.as_deref())
        {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3 AND snapshot->>'executionStarted'='true' AND snapshot->>'status'='resuming' AND snapshot->>'orgId'=$4 AND snapshot->>'projectId'=$5)",
            )
            .bind(super::super::approval::WORKFLOW)
            .bind(&network.run_id)
            .bind(claim)
            .bind(network.scope.org_id())
            .bind(network.scope.project_id().to_string())
            .fetch_one(&network.storage.pool)
            .await?
        } else if status == "suspended" && !truncated {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'owner'=$3 AND snapshot->>'agentId'=$4 AND snapshot->>'status'='suspended' AND snapshot->'network' IS NOT NULL AND snapshot->>'orgId'=$5 AND snapshot->>'projectId'=$6)",
            )
            .bind(super::super::approval::WORKFLOW)
            .bind(&network.run_id)
            .bind(&network.auth.user_id)
            .bind(&network.agent_id)
            .bind(network.scope.org_id())
            .bind(network.scope.project_id().to_string())
            .fetch_one(&network.storage.pool)
                .await?
        } else if status != "running"
            && let Some(claim) = network
                .execution_claim
                .as_deref()
                .or(network.approval_claim.as_deref())
        {
            !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'claim'=$3 AND snapshot->>'status'='resuming' AND snapshot->>'orgId'=$4 AND snapshot->>'projectId'=$5)",
            )
            .bind(super::super::approval::WORKFLOW)
            .bind(&network.run_id)
            .bind(claim)
            .bind(network.scope.org_id())
            .bind(network.scope.project_id().to_string())
            .fetch_one(&network.storage.pool)
            .await?
        } else {
            true
        };
        if !journal_committed || !cursor_committed {
            return Err(error);
        }
    }
    if let Some(journal) = network.journal.as_mut() {
        journal.commit_append(plan)?;
    }
    if network.pending_cursor.take().is_some() || network.terminal_memory.is_some() {
        network.terminal_memory = None;
    }
    if status != "running" && !network.execution_unresolved {
        network.approval_claim = None;
        network.execution_claim = None;
    }
    network.events.clear();
    if truncated {
        return Err(sqlx::Error::Protocol(
            "Agent event journal limit exceeded; event replay was truncated".into(),
        ));
    }
    Ok(saved_frame)
}
pub(super) async fn next_event(mut network: Network) -> Option<(Result<String, Infallible>, Option<Network>)> {
    if let Some(frame) = network.prefetched.take() {
        return Some((Ok(frame), Some(network)));
    }
    if network.events.is_empty()
        && !network.finished
        && let Err((_, error)) = network.advance().await
    {
        network.finished = true;
        network.event("error", error);
    }
    if network.events.is_empty() {
        return Some((Ok("data: [DONE]\n\n".to_owned()), None));
    }
    let mut chunk = String::new();
    let mut terminal = None;
    for event in &network.events {
        terminal = match event["type"].as_str() {
            Some("error") => Some("failed"),
            Some("finish") if event["payload"]["finishReason"] == "suspended" => Some("suspended"),
            Some("finish") => Some("success"),
            _ => terminal,
        };
        stream::event(&mut chunk, event.clone());
    }
    match persist_frame(&mut network, &chunk, terminal.unwrap_or("running")).await {
        Ok(frame) => chunk = frame,
        Err(error) => {
            tracing::error!(%error, "Network event journal append failed");
            let mut failed = String::new();
            stream::event(
                &mut failed,
                json!({"type":"error","runId":network.run_id,"from":"NETWORK","payload":{"error":"Agent run could not be saved"}}),
            );
            failed.push_str("data: [DONE]\n\n");
            return Some((Ok(failed), None));
        }
    }
    Some((Ok(chunk), Some(network)))
}
pub(super) fn failed_resume_stream(mut body: String, headers: &HeaderMap) -> Response {
    body.push_str("data: [DONE]\n\n");
    let mut response = native_raw_json(StatusCode::OK, Body::from(body), headers);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
}

pub(super) fn memory_error(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Agent memory could not be resolved"}),
        headers,
    )
}
pub(super) type Failure = (StatusCode, Value);
pub(super) fn failure(error: impl std::fmt::Display) -> Failure {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":error.to_string()}),
    )
}
