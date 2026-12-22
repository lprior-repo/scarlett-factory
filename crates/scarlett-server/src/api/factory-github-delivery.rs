use super::*;
use scarlett_runtime::github::dispatch::{
    Action, PullRequestSubscription, RetireStatus, SubscriptionData,
};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredSubscription {
    id: String,
    org_id: String,
    session_id: Option<String>,
    resource_id: String,
    thread_id: String,
    status: String,
    data: StoredData,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredData {
    installation_external_id: String,
    project_repository_id: String,
    repository_external_id: String,
    repository_slug: String,
    change_request_id: String,
    owner_id: String,
    source: String,
}

pub(super) async fn dispatch(
    pool: &PgPool,
    app: Option<&GithubAppAuth>,
    parsed: &ParsedWebhook,
) -> Result<bool, sqlx::Error> {
    let Some(notification) = classify(parsed) else {
        return Ok(true);
    };
    let target = scarlett_runtime::github::dispatch::subscription_target(&notification);
    let target_key = scarlett_core::contracts::github_subscription_keys::change_request_target_key(
        &target.installation_external_id,
        &target.repository_external_id,
        &target.change_request_id,
    );
    let rows = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('id',id,'orgId',org_id,'sessionId',session_id,'resourceId',resource_id,'threadId',thread_id,'status',status,'data',data) FROM integration_subscriptions WHERE integration_id='github' AND target_key=$1 AND (status='open' OR status='active' OR $2) ORDER BY created_at,id",
    )
    .bind(&target_key)
    .bind(notification.action == "reopened")
    .fetch_all(pool)
    .await?;

    let mut stored = Vec::with_capacity(rows.len());
    let mut subscriptions = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(row) = serde_json::from_value::<StoredSubscription>(row) else {
            tracing::warn!("Invalid GitHub notification subscription");
            continue;
        };
        if row.data.installation_external_id != target.installation_external_id
            || row.data.repository_external_id != target.repository_external_id
            || row.data.change_request_id != target.change_request_id
            || row.session_id.is_none()
            || row.thread_id.is_empty()
            || row.resource_id.is_empty()
            || !matches!(row.status.as_str(), "open" | "active")
                && notification.action != "reopened"
        {
            continue;
        }
        subscriptions.push(PullRequestSubscription {
            id: row.id.clone(),
            session_id: row.session_id.as_deref().unwrap_or_default().to_owned(),
            thread_id: Some(row.thread_id.clone()),
            data: SubscriptionData {
                source: row.data.source.clone(),
                repository_external_id: row.data.repository_external_id.clone(),
                repository_slug: row.data.repository_slug.clone(),
                change_request_id: row.data.change_request_id.clone(),
            },
        });
        stored.push(row);
    }
    if subscriptions.is_empty() {
        return Ok(true);
    }
    let permission = collaborator_permission(app, &notification).await;
    let slug = app.map(|app| app.slug.as_str());
    let identity = GithubAppIdentity::new(slug);
    let scarlett_runtime::github::dispatch::Plan::Dispatch { planned, .. } =
        scarlett_runtime::github::dispatch::plan(
            &notification,
            &parsed.event,
            &parsed.delivery_id,
            &parsed.payload,
            &subscriptions,
            Some(&GithubContext {
                identity: &identity,
                slug,
                extra_authorized_bots: &[],
                permissions: &Prefetched(permission),
            }),
        )
    else {
        return Ok(true);
    };
    let mut delivered = false;
    for (plan, row) in planned.iter().zip(&stored) {
        let Action::Deliver {
            draft,
            retire,
            announce_merged,
        } = &plan.action
        else {
            continue;
        };
        let mut tx = pool.begin().await?;
        if !owns_subscription(&mut tx, row, &target_key, notification.action == "reopened").await? {
            continue;
        }
        if *announce_merged {
            if let Some(content) =
                merged_announcement(&notification, draft.kind.as_str(), &parsed.delivery_id)
            {
                let already_announced = sqlx::query_scalar::<_, bool>(
                    r#"SELECT EXISTS (SELECT FROM scarlett_messages WHERE thread_id=$1 AND "resourceId"=$2
                       AND role='assistant' AND public.scarlett_message_metadata(content::text) ->> 'deliveryId'=$3)"#,
                )
                .bind(&row.thread_id)
                .bind(&row.resource_id)
                .bind(&parsed.delivery_id)
                .fetch_one(&mut *tx)
                .await?;
                if !already_announced {
                    let id = uuid::Uuid::new_v4().to_string();
                    let body = content.to_string();
                    scarlett_runtime::pg::scarlett_memory::append_turn_in(
                        &mut tx,
                        &[scarlett_runtime::pg::scarlett_memory::NewMessage {
                            id: &id,
                            role: "assistant",
                            thread_id: &row.thread_id,
                            resource_id: &row.resource_id,
                            content: &body,
                            created_at: None,
                        }],
                        None,
                    )
                    .await
                    .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
                }
            }
        }
        let signal = serde_json::json!({
            "source":"github", "kind":draft.kind, "summary":draft.summary,
            "priority":draft.priority, "payload":draft.payload,
            "sourceId":draft.source_id, "dedupeKey":draft.dedupe_key,
            "coalesceKey":draft.coalesce_key, "metadata":draft.metadata,
        });
        scarlett_runtime::pg::notifications::receive(
            &mut tx,
            &row.thread_id,
            &row.resource_id,
            "code-agent",
            &signal,
        )
        .await?;
        super::delivery::schedule(&mut tx).await?;
        if let Some(status) = retire_status(*retire) {
            sqlx::query("UPDATE integration_subscriptions SET status=$2,updated_at=now() WHERE id=$1::uuid AND integration_id='github'")
                .bind(&row.id)
                .bind(status)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        delivered = true;
    }
    Ok(!delivered)
}

async fn collaborator_permission(
    app: Option<&GithubAppAuth>,
    notification: &Notification<'_>,
) -> Option<String> {
    let (Some(app), Some(repository), Some(sender)) = (
        app,
        notification.metadata.repository.as_deref(),
        notification.metadata.sender.as_deref(),
    ) else {
        return None;
    };
    tokio::time::timeout(
        PERMISSION_CHECK_TIMEOUT,
        app.collaborator_permission(notification.target.installation_id, repository, sender),
    )
    .await
    .ok()
    .flatten()
}

async fn owns_subscription(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    row: &StoredSubscription,
    target_key: &str,
    include_terminal: bool,
) -> sqlx::Result<bool> {
    let still_open = sqlx::query_scalar::<_, bool>(
        "SELECT true FROM integration_subscriptions WHERE id=$1::uuid AND integration_id='github' AND org_id=$2 AND session_id=$3 AND resource_id=$4 AND thread_id=$5 AND target_key=$6 AND (status='open' OR status='active' OR $7) FOR UPDATE",
    )
    .bind(&row.id)
    .bind(&row.org_id)
    .bind(row.session_id.as_deref().unwrap_or_default())
    .bind(&row.resource_id)
    .bind(&row.thread_id)
    .bind(target_key)
    .bind(include_terminal)
    .fetch_optional(&mut **tx)
    .await?;
    if still_open.is_none() {
        return Ok(false);
    }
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
    .bind(row.session_id.as_deref().unwrap_or_default())
    .bind(&row.org_id)
    .bind(&row.data.owner_id)
    .bind(&row.thread_id)
    .bind(&row.resource_id)
    .bind(&row.data.project_repository_id)
    .fetch_optional(&mut **tx)
    .await
    .map(|value| value.is_some())
}

fn merged_announcement(
    notification: &Notification<'_>,
    kind: &str,
    delivery_id: &str,
) -> Option<Value> {
    if kind != "pull-request-merged" {
        return None;
    }
    let number =
        scarlett_runtime::github::js::js_number_string(notification.target.pull_request_number);
    Some(serde_json::json!({
        "content": format!("Pull request #{number} was merged."),
        "metadata": {"source":"github","kind":"pull-request-merged","deliveryId":delivery_id}
    }))
}

fn retire_status(status: Option<RetireStatus>) -> Option<&'static str> {
    status.map(RetireStatus::as_str)
}
