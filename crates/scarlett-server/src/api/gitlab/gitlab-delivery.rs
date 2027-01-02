use super::{
    ParsedGitLabWebhook, ProjectReads, classify_gitlab_webhook, js_number_string,
    merge_request_target_key,
};
use crate::units::agent_generate::notification;
use scarlett_runtime::gitlab::subscriptions::{Subscription, SubscriptionFields};
use scarlett_runtime::gitlab::webhook_classify::{GitLabNotification, Priority};
use scarlett_runtime::gitlab::webhook_dispatch::{requires_member, status_after_delivery};
use scarlett_runtime::gitlab::webhook_signal::build_signal;
use scarlett_runtime::pg::scarlett_memory::{self, NewMessage};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction, types::Json};
use uuid::Uuid;

#[path = "gitlab-summary.rs"]
mod summary;
pub(crate) use summary::run;

#[cfg(test)]
#[path = "gitlab-delivery-tests.rs"]
mod tests;

pub(super) async fn dispatch(
    storage: &ProjectReads,
    event: &ParsedGitLabWebhook,
) -> sqlx::Result<()> {
    let Some(note) = classify_gitlab_webhook(event) else {
        return Ok(());
    };
    let meta = &note.metadata;
    let project = js_number_string(meta.project_id);
    let key = merge_request_target_key(
        &meta.host,
        &project,
        &js_number_string(meta.merge_request_iid),
    );
    let subscriptions = sqlx::query_as::<_, (Value, String)>(
        "SELECT jsonb_build_object('id', id, 'orgId', org_id, 'targetKey', target_key,
          'sessionId', session_id, 'resourceId', resource_id, 'threadId', thread_id,
          'status', status, 'data', data), xmin::text
         FROM integration_subscriptions WHERE integration_id='gitlab' AND org_id='local' AND target_key=$1
          AND (status='open' OR $2) ORDER BY created_at,id",
    )
    .bind(key)
    .bind(note.action == "reopen")
    .fetch_all(&storage.pool)
    .await?;
    if subscriptions.is_empty() {
        return Ok(());
    }
    let gated = requires_member(note.kind);
    let mut installation = None;
    if gated {
        let (Some(client), Some(sender)) = (storage.live_gitlab("local").await?, &meta.sender) else {
            return Ok(());
        };
        installation = client.oauth_connection_id().map(|id| format!("oauth:{id}"));
        if !client.webhook_actor(&meta.host, &project, sender).await.0 {
            return Ok(());
        }
    }
    for (row, version) in subscriptions {
        let subscription = match Subscription::deserialize(&row) {
            Ok(subscription) => subscription,
            Err(_) => {
                tracing::warn!(subscription = ?row["id"], "Invalid GitLab subscription");
                continue;
            }
        };
        let data = &subscription.fields.data;
        if (gated && data.installation_external_id != installation.as_deref().unwrap_or("direct"))
            || data.project_id.to_string() != project
            || data.host != meta.host
            || data.change_request_id.to_string() != js_number_string(meta.merge_request_iid)
        {
            continue;
        }
        if let Err(error) =
            receive(storage, &subscription, &version, &note, &event.delivery_id).await
        {
            tracing::warn!(
                subscription = %subscription.id,
                sqlstate = ?error.as_database_error().and_then(|db| db.code()),
                "GitLab notification delivery failed"
            );
        }
    }
    Ok(())
}

async fn receive(
    storage: &ProjectReads,
    sub: &Subscription,
    version: &str,
    note: &GitLabNotification,
    delivery_id: &str,
) -> sqlx::Result<()> {
    let scope = &sub.fields;
    let mut tx = storage.pool.begin().await?;
    let active = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS (SELECT 1 FROM factory_run_bindings WHERE thread_id=t.id AND status='active')
           FROM integration_subscriptions i JOIN scarlett_threads t
             ON t.id=i.thread_id AND t."resourceId"=i.resource_id
           WHERE i.id::text=$1 AND i.xmin::text=$2 FOR UPDATE OF i,t"#,
    )
    .bind(&sub.id)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(active) = active else { return Ok(()) };
    let claimed = sqlx::query(
        "INSERT INTO public.gitlab_notification_deliveries (subscription_id, delivery_id)
         VALUES ($1::uuid, $2) ON CONFLICT (subscription_id, delivery_id) DO NOTHING",
    )
    .bind(&sub.id)
    .bind(delivery_id)
    .execute(&mut *tx)
    .await?;
    if claimed.rows_affected() == 0 {
        return Ok(());
    }
    let mut signal = build_signal(note, delivery_id, sub);
    if existing_delivery(&mut tx, scope, &signal).await? {
        tx.commit().await?;
        return Ok(());
    }
    let reason = match (note.priority, active) {
        (Priority::Urgent, _) => "urgent",
        (Priority::High, false) => "idle-high",
        (Priority::Medium, false) => "idle-medium",
        (Priority::High, true) => "active-high-summary-then-full",
        (Priority::Low, false) => "idle-low-summary",
        (_, true) => "active-batch-summary",
    };
    let summary = note.priority == Priority::Low || (active && note.priority != Priority::Urgent);
    if summary {
        signal["summaryAt"] = json!(chrono::Utc::now().to_rfc3339());
        if note.priority == Priority::High {
            signal["deliverAt"] = signal["summaryAt"].clone();
        }
        signal["deliveryReason"] = json!(reason);
    }
    // While paused, a notification that would wake the agent stays pending;
    // the dispatch schedule delivers it in full after the pause. Without a
    // coalesce key it keeps its own row: another event of its kind must not
    // replace what nobody has read yet.
    let held = !summary && storage.dispatch_pause.refresh().await;
    if held {
        signal["coalesceKey"] = Value::Null;
        signal["deliverAt"] = json!(chrono::Utc::now().to_rfc3339());
        signal["deliveryReason"] = json!(reason);
    }
    let receipt = scarlett_runtime::pg::notifications::receive(
        &mut tx,
        &scope.thread_id,
        &scope.resource_id,
        "code-agent",
        &signal,
    )
    .await?;
    let wake = if !summary && !held && owner(&mut tx, scope).await? {
        Some(
            deliver(
                &mut tx,
                &scope.thread_id,
                &scope.resource_id,
                &signal,
                &receipt.id,
                Some(reason),
            )
            .await?,
        )
    } else {
        if !summary && !held {
            failed(&mut tx, &scope.thread_id, &receipt.id).await?;
        }
        schedule(&mut tx).await?;
        None
    };
    if let Some(status) = status_after_delivery(note.kind) {
        sqlx::query(
            "UPDATE integration_subscriptions SET status=$2,updated_at=now() WHERE id::text=$1",
        )
        .bind(&sub.id)
        .bind(status)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    if let Some(content) = wake {
        respond(storage, scope, &content).await?;
    }
    Ok(())
}

async fn existing_delivery(
    tx: &mut Transaction<'_, Postgres>,
    scope: &SubscriptionFields,
    signal: &Value,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
            SELECT 1 FROM scarlett_notifications
            WHERE "threadId"=$1 AND "resourceId"=$2 AND "agentId"='code-agent' AND source='gitlab'
              AND "coalesceKey"=$3
              AND "dedupeKey"="sourceId" || ':' || $4 || ':' || "threadId"
              AND ("sourceId"=$5 OR metadata->>'deliveryId'=$5)
        )"#,
    )
    .bind(&scope.thread_id)
    .bind(&scope.resource_id)
    .bind(signal["coalesceKey"].as_str())
    .bind(scope.session_id.as_deref().unwrap_or("null"))
    .bind(signal["sourceId"].as_str())
    .fetch_one(&mut **tx)
    .await
}

async fn deliver(
    tx: &mut Transaction<'_, Postgres>,
    thread: &str,
    resource: &str,
    signal: &Value,
    receipt: &str,
    reason: Option<&str>,
) -> sqlx::Result<Value> {
    let id = Uuid::new_v4().to_string();
    let content = notification::content(signal, receipt, &id);
    append_message(tx, thread, resource, &id, "signal", &content).await?;
    sqlx::query(
        r#"UPDATE scarlett_notifications SET status='delivered', "deliveredSignalId"=$3,
             "deliveredAt"=now(), "deliveredAtZ"=now(), "deliveryReason"=COALESCE($4,"deliveryReason"),
             "lastDeliveryAttemptAt"=CASE WHEN $4 IS NULL THEN now() ELSE "lastDeliveryAttemptAt" END,
             "lastDeliveryAttemptAtZ"=CASE WHEN $4 IS NULL THEN now() ELSE "lastDeliveryAttemptAtZ" END,
             "updatedAt"=now(), "updatedAtZ"=now()
           WHERE "threadId"=$1 AND id=$2"#,
    )
    .bind(thread)
    .bind(receipt)
    .bind(id)
    .bind(reason)
    .execute(&mut **tx)
    .await?;

    Ok(content)
}

pub(super) async fn deliver_rule(
    tx: &mut Transaction<'_, Postgres>,
    thread: &str,
    resource: &str,
    signal: &Value,
) -> sqlx::Result<Value> {
    let receipt =
        scarlett_runtime::pg::notifications::receive(tx, thread, resource, "code-agent", signal)
            .await?;
    deliver(tx, thread, resource, signal, &receipt.id, Some("idle-high")).await
}

pub(super) async fn append_state(
    tx: &mut Transaction<'_, Postgres>,
    thread: &str,
    resource: &str,
    state: &scarlett_runtime::processors::signal::StateSnapshot,
) -> sqlx::Result<()> {
    let previous: Option<Value> = sqlx::query_scalar(
        r#"SELECT metadata::jsonb->'scarlett'->'stateSignals'->$3::text
           FROM scarlett_threads WHERE id=$1 AND "resourceId"=$2 FOR UPDATE"#,
    )
    .bind(thread)
    .bind(resource)
    .bind(state.id)
    .fetch_one(&mut **tx)
    .await?;
    let tracking = previous.unwrap_or_default();
    let unchanged =
        tracking["currentCacheKey"] == state.cache_key && tracking["currentMode"] == "snapshot";
    if unchanged
        && let Some(id) = tracking["lastSnapshotSignalId"].as_str()
        && sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT FROM scarlett_messages WHERE thread_id=$1 AND "resourceId"=$2
               AND id=$3 AND role='signal' AND type=$4)"#,
        )
        .bind(thread)
        .bind(resource)
        .bind(id)
        .bind(state.id)
        .fetch_one(&mut **tx)
        .await?
    {
        return Ok(());
    }
    let version = tracking["version"]
        .as_u64()
        .unwrap_or_default()
        .saturating_add(u64::from(!unchanged))
        .max(1);
    let id = Uuid::new_v4().to_string();
    let content = notification::state_content(state, version, thread, &id);
    append_message(tx, thread, resource, &id, "signal", &content).await?;
    let mut copies = tracking["activeCopies"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    copies.push(json!({"id":id,"mode":"snapshot","version":version,"cacheKey":state.cache_key}));
    let next = json!({"currentCacheKey":state.cache_key,"currentMode":"snapshot","version":version,
        "lastSignalId":id,"lastSnapshotSignalId":id,"updatedAt":content["metadata"]["signal"]["createdAt"],
        "activeCopies":copies});
    sqlx::query(
        r#"UPDATE scarlett_threads SET metadata=metadata::jsonb || jsonb_build_object('scarlett',
           COALESCE(metadata::jsonb->'scarlett','{}') || jsonb_build_object('stateSignals',
              COALESCE(metadata::jsonb->'scarlett'->'stateSignals','{}') || jsonb_build_object($3::text,$4::jsonb)))
           WHERE id=$1 AND "resourceId"=$2"#
    ).bind(thread).bind(resource).bind(state.id).bind(next).execute(&mut **tx).await?;
    Ok(())
}

async fn failed(
    tx: &mut Transaction<'_, Postgres>,
    thread: &str,
    receipt: &str,
) -> sqlx::Result<()> {
    let error = format!(
        "Factory session {} can't be woken as its owner: no Factory session row names its owner.",
        thread
    );
    sqlx::query(
        r#"UPDATE scarlett_notifications SET "lastDeliveryError"=$3, "updatedAt"=now(),"updatedAtZ"=now(),
       "lastDeliveryAttemptAt"=now(), "lastDeliveryAttemptAtZ"=now(),
       status=CASE WHEN "deliveryAttempts">=4 THEN 'failed' ELSE 'pending' END,
       "deliveryAttempts"="deliveryAttempts"+1, "deliverAt"=now(), "deliverAtZ"=now()
       WHERE "threadId"=$1 AND id=$2"#,
    )
    .bind(thread)
    .bind(receipt)
    .bind(error)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

async fn respond(
    storage: &ProjectReads,
    scope: &SubscriptionFields,
    content: &Value,
) -> sqlx::Result<()> {
    let (answer, usage) = notification::respond(storage, &scope.into(), content).await;
    let mut tx = storage.pool.begin().await?;
    if owner(&mut tx, scope).await? {
        append_answer(
            &mut tx,
            &scope.thread_id,
            &scope.resource_id,
            &answer,
            usage.as_ref(),
        )
        .await?;
        tx.commit().await?;
    }

    Ok(())
}

pub(super) async fn respond_rule(
    storage: &ProjectReads,
    binding: &scarlett_runtime::processors::work_item::WorkItemRunBinding,
    owner: &str,
    resource: &str,
    content: &Value,
) -> sqlx::Result<()> {
    let thread = &binding.thread_id;
    let scope = notification::NotificationContext {
        org_id: &binding.org_id,
        owner_id: Some(owner),
        session_id: Some(&binding.session_id),
        thread_id: thread,
        resource_id: resource,
    };
    let (answer, usage) = notification::respond(storage, &scope, content).await;
    let mut tx = storage.pool.begin().await?;
    let current = sqlx::query_scalar::<_, bool>(
        r#"SELECT true FROM source_control_sessions s
           JOIN scarlett_threads t ON t.id=$4 AND t."resourceId"=$5
           JOIN factory_run_bindings b ON b.org_id=s.org_id
             AND b.factory_project_id=s.factory_project_id AND b.session_id=s.session_id
             AND b.thread_id=t.id AND b.status='active' AND b.stop_requested_at IS NULL
           WHERE s.session_id=$1 AND s.org_id=$2 AND s.user_id=$3
             AND t.metadata->>'factorySessionId'=s.session_id
             AND b.id=$6::uuid AND b.resource_id=$5 AND b.factory_project_id=$7
             AND b.branch=$8 AND s.branch=$8 AND b.revoked_at IS NULL
           FOR SHARE OF s,b FOR UPDATE OF t"#,
    )
    .bind(&binding.session_id)
    .bind(&binding.org_id)
    .bind(owner)
    .bind(thread)
    .bind(resource)
    .bind(&binding.id)
    .bind(&binding.factory_project_id)
    .bind(&binding.branch)
    .fetch_optional(&mut *tx)
    .await?;
    if current.is_some() {
        append_answer(&mut tx, thread, resource, &answer, usage.as_ref()).await?;
        tx.commit().await?;
    }
    Ok(())
}

async fn append_answer(
    tx: &mut Transaction<'_, Postgres>,
    thread: &str,
    resource: &str,
    answer: &Value,
    usage: Option<&Value>,
) -> sqlx::Result<()> {
    append_message(
        tx,
        thread,
        resource,
        &Uuid::new_v4().to_string(),
        "assistant",
        answer,
    )
    .await?;
    if let Some(usage) = usage.filter(|usage| usage["totalTokens"].is_number()) {
        let prior: Option<Value> = sqlx::query_scalar(
            r#"SELECT metadata->'tokenUsage' FROM scarlett_threads WHERE id=$1 AND "resourceId"=$2 FOR UPDATE"#,
        )
        .bind(thread)
        .bind(resource)
        .fetch_one(&mut **tx)
        .await?;
        let usage = notification::sum_usage(&prior.unwrap_or_default(), usage);
        sqlx::query(r#"UPDATE scarlett_threads SET metadata=COALESCE(metadata,'{}'::jsonb) || jsonb_build_object('tokenUsage',$3::jsonb)
            WHERE id=$1 AND "resourceId"=$2"#)
            .bind(thread)
            .bind(resource)
            .bind(Json(usage))
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

async fn owner(
    tx: &mut Transaction<'_, Postgres>,
    scope: &SubscriptionFields,
) -> sqlx::Result<bool> {
    sqlx::query_scalar::<_, bool>(
        r#"SELECT true FROM source_control_sessions s
           JOIN scarlett_threads t ON t.id=$4 AND t."resourceId"=$5
           WHERE s.session_id=$1 AND s.org_id=$2 AND s.user_id=$3 AND s.project_repository_id=$6
             AND (s.session_id=t.id OR t.metadata->>'factorySessionId'=s.session_id)
             AND (t."resourceId" IN (s.session_id,s.user_id)
               OR (t."resourceId"=s.factory_project_id AND (s.visibility='org' OR EXISTS (
                 SELECT 1 FROM factory_run_bindings b WHERE b.org_id=s.org_id
                   AND b.factory_project_id=s.factory_project_id AND b.session_id=s.session_id))))
           FOR SHARE OF s"#,
    )
    .bind(&scope.session_id)
    .bind(&scope.org_id)
    .bind(&scope.data.owner_id)
    .bind(&scope.thread_id)
    .bind(&scope.resource_id)
    .bind(&scope.data.project_repository_id)
    .fetch_optional(&mut **tx)
    .await
    .map(|row| row.is_some())
}

async fn append_message(
    tx: &mut Transaction<'_, Postgres>,
    thread: &str,
    resource: &str,
    id: &str,
    role: &str,
    content: &Value,
) -> sqlx::Result<()> {
    scarlett_memory::append_turn_in(
        tx,
        &[NewMessage {
            id,
            role,
            thread_id: thread,
            resource_id: resource,
            content: &content.to_string(),
            created_at: Some(&chrono::Utc::now().to_rfc3339()),
        }],
        None,
    )
    .await
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))
}

pub(super) async fn schedule(tx: &mut Transaction<'_, Postgres>) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO scarlett_schedules (id, target, cron, status, next_fire_at, created_at, updated_at, metadata)
       VALUES ('__scarlett_notification_dispatch','{"type":"workflow","inputData":{"limit":100},"workflowId":"__scarlett_notification_dispatcher"}',
          '*/1 * * * *','active',($1::bigint/60000+1)*60000,$1,$1,'{"feature":"notifications","internal":true}')
       ON CONFLICT (id) DO UPDATE SET updated_at=EXCLUDED.updated_at"#,
    )
    .bind(chrono::Utc::now().timestamp_millis())
    .execute(&mut **tx)
    .await?;
    Ok(())
}
