use super::{
    ProjectReads, SubscriptionFields, append_message, deliver, failed, notification, owner, respond,
};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::types::Json;
use tokio::sync::watch;
use uuid::Uuid;

pub(crate) async fn run(storage: ProjectReads, mut shutdown: watch::Receiver<bool>) -> u64 {
    let mut settled = 0;
    while !*shutdown.borrow() {
        match tick(&storage).await {
            Ok(count) => settled += count,
            Err(error) => tracing::error!(%error, "GitLab notification dispatch failed"),
        }
        let wait = 60_000 - Utc::now().timestamp_millis().rem_euclid(60_000);
        tokio::select! {
            _ = shutdown.changed() => break,
            () = tokio::time::sleep(std::time::Duration::from_millis(wait as u64)) => {}
        }
    }
    settled
}

async fn tick(storage: &ProjectReads) -> sqlx::Result<u64> {
    if storage.dispatch_pause.refresh().await {
        return Ok(0);
    }
    let now = Utc::now().timestamp_millis();
    let claimed = sqlx::query(
        "UPDATE scarlett_schedules SET status='active',last_fire_at=next_fire_at,
                next_fire_at=($1::bigint/60000+1)*60000,updated_at=$1
         WHERE id='__scarlett_notification_dispatch' AND status IN ('active','paused') AND next_fire_at<=$1
           AND org_id IS NULL AND project_id IS NULL AND owner_user_id IS NULL
           AND metadata @> '{\"feature\":\"notifications\",\"internal\":true}'::jsonb
           AND target->>'workflowId'='__scarlett_notification_dispatcher'",
    )
    .bind(now)
    .execute(&storage.pool)
    .await?;
    if claimed.rows_affected() == 0 {
        return Ok(0);
    }
    let groups = sqlx::query_as::<_, (String, String)>(
        r#"SELECT "threadId","resourceId" FROM scarlett_notifications n
           WHERE source='gitlab' AND "agentId"='code-agent' AND "resourceId" IS NOT NULL AND status='pending'
             AND ("summaryAt"<=now() OR "deliverAt"<=now())
             AND NOT EXISTS (SELECT 1 FROM factory_run_bindings WHERE thread_id=n."threadId" AND status='active')
           GROUP BY "threadId","resourceId" ORDER BY min("updatedAt"),"threadId" LIMIT 100"#,
    )
    .fetch_all(&storage.pool)
    .await?;
    let mut settled = 0;
    for (thread, resource) in groups {
        match flush(storage, &thread, &resource, 100 - settled).await {
            Ok(count) => settled += count,
            Err(error) => tracing::error!(%error, "GitLab notification batch failed"),
        }
        if settled >= 100 {
            break;
        }
    }
    let mut tx = storage.pool.begin().await?;
    sqlx::query(
        "SELECT 1 FROM scarlett_schedules WHERE id='__scarlett_notification_dispatch' FOR UPDATE",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"DELETE FROM scarlett_schedules
        WHERE id='__scarlett_notification_dispatch' AND status='active' AND updated_at=$1
          AND target->>'workflowId'='__scarlett_notification_dispatcher'
          AND NOT EXISTS (SELECT 1 FROM scarlett_notifications WHERE status='pending'
            AND ("deliverAt" IS NOT NULL OR "summaryAt" IS NOT NULL))"#,
    )
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(settled)
}

async fn flush(
    storage: &ProjectReads,
    thread: &str,
    resource: &str,
    limit: u64,
) -> sqlx::Result<u64> {
    let mut tx = storage.pool.begin().await?;
    let scope = sqlx::query_scalar::<_, Json<SubscriptionFields>>(
        r#"SELECT jsonb_build_object('orgId', i.org_id,'targetKey',i.target_key,'sessionId',i.session_id,
             'resourceId',i.resource_id,'threadId',i.thread_id,'status',i.status,'data',i.data)
           FROM integration_subscriptions i JOIN scarlett_threads t ON t.id=i.thread_id AND t."resourceId"=i.resource_id
           WHERE i.integration_id='gitlab' AND i.thread_id=$1 AND i.resource_id=$2
             AND NOT EXISTS (SELECT 1 FROM factory_run_bindings WHERE thread_id=t.id AND status='active')
             AND EXISTS (SELECT 1 FROM scarlett_notifications n WHERE n."threadId"=t.id AND n."resourceId"=$2
               AND n."agentId"='code-agent' AND n.source='gitlab' AND n.status='pending'
               AND n."dedupeKey"=n."sourceId" || ':' || i.session_id || ':' || t.id
               AND (n."summaryAt"<=now() OR n."deliverAt"<=now()))
           ORDER BY i.created_at,i.id LIMIT 1 FOR UPDATE OF i,t SKIP LOCKED"#,
    )
    .bind(thread)
    .bind(resource)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(Json(scope)) = scope else {
        return Ok(0);
    };
    let items = sqlx::query_as::<_, (String, Value)>(
        r#"SELECT id, to_jsonb(n) - 'payload' FROM scarlett_notifications n
           WHERE "threadId"=$1 AND "resourceId"=$2 AND "agentId"='code-agent' AND status='pending'
             AND source='gitlab' AND "dedupeKey"="sourceId" || ':' || $3 || ':' || "threadId"
             AND ("summaryAt"<=now() OR "deliverAt"<=now())
           ORDER BY "createdAt",id LIMIT $4 FOR UPDATE"#,
    )
    .bind(thread)
    .bind(resource)
    .bind(&scope.session_id)
    .bind(limit as i64)
    .fetch_all(&mut *tx)
    .await?;
    if items.is_empty() {
        return Ok(0);
    }
    let count = items.len() as u64;
    if !owner(&mut tx, &scope).await? {
        for (id, _) in items {
            failed(&mut tx, thread, &id).await?
        }
        tx.commit().await?;
        return Ok(count);
    }
    let mut wake = Vec::new();
    let mut ids = Vec::new();
    for (id, signal) in items {
        if signal["summaryAt"].is_null() {
            wake.push(
                deliver(
                    &mut tx,
                    &scope.thread_id,
                    &scope.resource_id,
                    &signal,
                    &id,
                    None,
                )
                .await?,
            );
        } else {
            ids.push((id, signal["priority"].as_str().unwrap_or("low").to_owned()));
        }
    }
    if !ids.is_empty() {
        let id = Uuid::new_v4().to_string();
        let mut priorities = std::collections::BTreeMap::new();
        let ids: Vec<_> = ids
            .into_iter()
            .map(|(record, priority)| {
                *priorities.entry(priority).or_insert(0usize) += 1;
                record
            })
            .collect();
        let highest = ["high", "medium", "low"]
            .into_iter()
            .find(|p| priorities.contains_key(*p))
            .unwrap_or("low");
        let pending = ids.len();
        let metadata = json!({
            "notification":{"signal":"summary","pending":pending,"groups":[{"source":"gitlab","count":pending}],
              "byPriority":priorities,"notificationIds":ids,"priority":highest},
            "notificationSummary":{"threadId":thread,"resourceId":resource,"agentId":"code-agent",
              "pending":pending,"bySource":{"gitlab":pending},"byPriority":priorities,"notificationIds":ids},
            "notificationIds":ids
        });
        let message = notification::signal_content(
            &id,
            "notification-summary",
            &format!("gitlab: {pending}"),
            json!({"pending":pending,"priority":highest}),
            metadata,
        );
        append_message(
            &mut tx,
            &scope.thread_id,
            &scope.resource_id,
            &id,
            "signal",
            &message,
        )
        .await?;
        sqlx::query(
            r#"UPDATE scarlett_notifications SET "summaryAt"=NULL,"summaryAtZ"=NULL,
             "summarySignalId"=$3,"lastDeliveryAttemptAt"=now(),"lastDeliveryAttemptAtZ"=now(),
             "updatedAt"=now(),"updatedAtZ"=now() WHERE "threadId"=$1 AND id=ANY($2)"#,
        )
        .bind(thread)
        .bind(ids)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        if highest != "low" {
            wake.push(message);
        }
    }
    tx.commit().await?;
    for message in wake {
        if let Err(error) = respond(storage, &scope, &message).await {
            tracing::error!(%error, "Failed to store GitLab notification response");
        }
    }
    Ok(count)
}
