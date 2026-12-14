use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Extension, Request, State};
use axum::http::{HeaderMap, StatusCode, request::Parts};
use axum::response::Response;
use chrono::{SubsecRound as _, Utc};
use serde_json::{Map, Value, json};
use std::time::Duration;

use super::factory_feed_events::{Feed, bump_board_version};
use super::factory_intake_config::get_config;
use super::factory_intake_init::{ensure_intake_ready, selection_enabled, selection_source_ids};
use super::factory_intake_order_routes::OrderError;
use super::factory_intake_order_store::uses_intake_order;
use super::factory_intake_route_again::{
    Placement, Resolution, Source, SourceOwnership, resolve_for,
};
use super::factory_intake_route_again_file::{Filing, file};
use super::factory_intake_route_again_queue::{history, resolve_source};
use super::factory_metrics_storage::SplitWindow;
use super::github_collaborator::GithubAppAuth;
use super::{Original, ProjectReads, native_json, original};
use factory_github::classify::{Notification, classify};
use factory_github::identity::GithubAppIdentity;
use factory_github::js::js_number_string;
use factory_github::metadata::{Metadata, normalize};
use factory_github::request::{
    DeliveryHeaders, ParsedWebhook, acknowledged, is_supported_event, parse as parse_github_webhook,
};
use factory_github::sender::{
    AUTHOR_GATED_KINDS, CollaboratorPermissions, GithubContext, is_authorized_sender, is_bot_sender,
};
use factory_gitlab::gitlab_rules::{event_name, route_source_keys, untrusted_arrival};
use factory_gitlab::webhook::SUPPORTED_GITLAB_WEBHOOK_EVENTS;
use factory_gitlab::webhook_classify::{classify_gitlab_webhook, gitlab_webhook_host};
use mastra_contracts::gitlab_reference::{decode_issue_reference, encode_canonical_source_id};
use mastra_contracts::gitlab_subscription_key::{
    merge_request_target_key, normalize_subscription_host,
};
use mastra_contracts::gitlab_webhook_metadata::normalize_gitlab_webhook_metadata;
use mastra_contracts::gitlab_webhook_request::{
    GitLabWebhookHeaders, GitLabWebhookRequestError, ParsedGitLabWebhook, parse_gitlab_webhook,
};
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;

const WEBHOOK_BODY_LIMIT: usize = 10 * 1024 * 1024;
const PERMISSION_CHECK_TIMEOUT: Duration = Duration::from_secs(5);
const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";
const FACTORY_TRIAGE_COMMENT_MARKER: &str = "<!-- mastra-factory-triage -->";
const LINKED_PROJECTS_SQL: &str = r#"SELECT DISTINCT p.org_id, p.id::text, i.provider_metadata->>'host'
    FROM source_control_installations i
    JOIN source_control_repositories r ON r.installation_id = i.id::text AND r.external_id = $3
    JOIN factory_project_repositories pr ON pr.repository_id = r.id::text
    JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id
      AND c.integration_id = i.integration_id AND c.installation_id = i.id::text
    JOIN factory_projects p ON p.id::text = c.factory_project_id AND p.org_id = i.org_id
    WHERE i.integration_id = $1 AND ($2::text IS NULL OR i.external_id = $2)"#;
const BOARDS_EXIST_SQL: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_boards WHERE org_id = $1 AND factory_project_id = $2)";
const PROVENANCE_SUBSCRIBED_SQL: &str = "SELECT EXISTS (SELECT 1 FROM integration_subscriptions \
    WHERE integration_id = 'github' AND target_key = $1 AND status = 'active')";
const WORK_ITEM_MENTIONED_SQL: &str = r#"SELECT EXISTS (SELECT 1 FROM factory_work_items w
    WHERE w.org_id = $1 AND w.factory_project_id = $2
      AND EXISTS (SELECT 1 FROM unnest($3::text[]) AS n(needle) WHERE position(n.needle IN w::text) > 0))
    OR EXISTS (SELECT 1 FROM factory_work_item_sources s
    WHERE s.org_id = $1 AND s.factory_project_id = $2
      AND EXISTS (SELECT 1 FROM unnest($3::text[]) AS n(needle) WHERE position(n.needle IN s::text) > 0))"#;
const RULE_INGRESS_SQL: &str = "INSERT INTO factory_rule_ingress \
    (id, org_id, factory_project_id, identity, result, created_at) \
    VALUES (gen_random_uuid(), $1, $2, $3, $4, $5) \
    ON CONFLICT (org_id, factory_project_id, identity) DO NOTHING RETURNING id::text";
const RULE_EVALUATION_SQL: &str = "INSERT INTO factory_rule_evaluations (id, ingress_id, created_at) \
    VALUES (gen_random_uuid(), $1, $2) RETURNING id::text";
const GITLAB_OWN_MR_CARD_SQL: &str = r#"SELECT b.id::text, b.revision
    FROM factory_work_item_sources s
    JOIN factory_board_items b ON b.work_item_id=s.work_item_id AND b.org_id=s.org_id
      AND b.factory_project_id=s.factory_project_id
    WHERE s.org_id=$1 AND s.factory_project_id=$2 AND s.provider='gitlab'
      AND s.integration_id='gitlab' AND s.source_type='pull-request' AND s.role='origin'
      AND s.external_id IN ($3, 'pull-request:' || $3)
      AND (SELECT count(*) FROM factory_work_item_sources own
           WHERE own.org_id=s.org_id AND own.factory_project_id=s.factory_project_id
             AND own.work_item_id=s.work_item_id)=1
      AND NOT EXISTS (SELECT FROM factory_work_item_sources attached
           WHERE attached.org_id=s.org_id AND attached.factory_project_id=s.factory_project_id
             AND attached.provider='gitlab' AND attached.integration_id='gitlab'
             AND attached.external_id IN ($3, 'pull-request:' || $3)
             AND (attached.source_type <> 'pull-request' OR attached.role='attached'))
    LIMIT 2"#;
const GITLAB_BRANCH_OWNERS_SQL: &str = r#"SELECT b.id::text, b.revision, b.board,
    (SELECT count(*) <= 1 AND count(*) = count(*) FILTER (
        WHERE mr.work_item_id=b.work_item_id AND mr.provider='gitlab')
     FROM factory_work_item_sources mr
     WHERE mr.org_id=b.org_id AND mr.factory_project_id=b.factory_project_id
       AND mr.integration_id='gitlab' AND mr.source_type='pull-request' AND mr.role='attached'
       AND mr.external_id IN ($4, 'pull-request:' || $4)) AS compatible,
    CASE WHEN src.integration_id='gitlab' AND src.source_type='issue' THEN src.external_id END AS issue
    FROM factory_board_items b
    LEFT JOIN LATERAL (
        SELECT s.integration_id, s.source_type, s.external_id FROM factory_work_item_sources s
        WHERE s.org_id=b.org_id AND s.factory_project_id=b.factory_project_id
          AND s.work_item_id=b.work_item_id
        ORDER BY s.role IS NOT DISTINCT FROM 'attached', s.created_at, s.id LIMIT 1
    ) src ON true
    WHERE b.org_id=$1 AND b.factory_project_id=$2 AND src.source_type IS DISTINCT FROM 'pull-request'
      AND EXISTS (SELECT FROM jsonb_each(
        CASE WHEN jsonb_typeof(b.sessions)='object' THEN b.sessions ELSE '{}'::jsonb END
      ) session WHERE session.value->>'branch'=$3) FOR UPDATE OF b"#;
const PULL_REQUEST_SUBSCRIPTIONS_SQL: &str = r#"SELECT session_id, resource_id, thread_id
    FROM integration_subscriptions
    WHERE integration_id = 'github' AND target_key = $1 AND ($2 OR status = 'open')
    ORDER BY created_at ASC"#;
const THREAD_EXISTS_SQL: &str = "SELECT EXISTS (SELECT 1 FROM mastra_threads WHERE id = $1)";

enum GithubIngress {
    Acknowledged(bool),
    Proxy,
}

fn message_is_high_priority(decision: &Value) -> bool {
    match decision.get("priority") {
        None | Some(Value::Null) => true,
        Some(Value::String(priority)) => priority == "high",
        Some(_) => false,
    }
}

pub(super) async fn github(
    State(original): State<Original>,
    Extension(projects): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if !projects.github_configured {
        return super::factory_request_gate::not_found(&request);
    }
    let (parts, body) = request.into_parts();
    let body = match to_bytes(body, WEBHOOK_BODY_LIMIT).await {
        Ok(body) => body,
        Err(_) => {
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body too large",
                &parts.headers,
            );
        }
    };
    let raw: &[u8] = &body;
    let raw = raw.strip_prefix(UTF8_BOM).unwrap_or(raw);
    let headers = DeliveryHeaders {
        event: header_text(&parts.headers, "x-github-event"),
        delivery_id: header_text(&parts.headers, "x-github-delivery"),
        signature: header_text(&parts.headers, "x-hub-signature-256"),
    };
    let parsed =
        match parse_github_webhook(Some(projects.github_webhook_secret.as_str()), headers, raw) {
            Ok(parsed) => parsed,
            Err(rejection) => {
                let status =
                    StatusCode::from_u16(rejection.status).unwrap_or(StatusCode::BAD_REQUEST);
                return response(status, rejection.body, &parts.headers);
            }
        };
    if !is_supported_event(&parsed.event) {
        return response(StatusCode::ACCEPTED, acknowledged(true), &parts.headers);
    }
    match github_ingress(
        &projects.pool,
        projects.github_app.as_deref(),
        &projects.split_window,
        &parsed,
    )
    .await
    {
        Ok(GithubIngress::Acknowledged(ignored)) => {
            response(StatusCode::ACCEPTED, acknowledged(ignored), &parts.headers)
        }
        Ok(GithubIngress::Proxy) => route_to_ingress(original, parts, body).await,
        Err(error) => {
            eprintln!("[Mastra Factory] POST /web/github/webhook failed: {error}");
            let message = match &error {
                sqlx::Error::Database(database) => database.message().to_owned(),
                other => other.to_string(),
            };
            response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error", "message": message}),
                &parts.headers,
            )
        }
    }
}

async fn linked_projects(
    pool: &PgPool,
    integration: &str,
    installation: Option<&str>,
    repository: &str,
    host: Option<&str>,
) -> sqlx::Result<Vec<(String, String)>> {
    let rows = sqlx::query_as::<_, (String, String, Option<String>)>(LINKED_PROJECTS_SQL)
        .bind(integration)
        .bind(installation)
        .bind(repository)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(org, project, stored)| {
            host.is_none_or(|expected| {
                stored.is_some_and(|h| normalize_subscription_host(&h) == expected)
            })
            .then_some((org, project))
        })
        .collect())
}

async fn github_ingress(
    pool: &PgPool,
    app: Option<&GithubAppAuth>,
    window: &SplitWindow,
    parsed: &ParsedWebhook,
) -> Result<GithubIngress, sqlx::Error> {
    let metadata = normalize(&parsed.event, &parsed.delivery_id, &parsed.payload);
    eprintln!("[GitHub Webhook] {}", github_log(&metadata));
    if parsed.event == "push" {
        return Ok(GithubIngress::Proxy);
    }
    let (Some(installation_id), Some(repository_id)) =
        (metadata.installation_id, metadata.repository_id)
    else {
        return dispatch(pool, app, parsed).await;
    };
    let installation_id = js_number_string(installation_id);
    let repository_id = js_number_string(repository_id);
    let linked =
        linked_projects(pool, "github", Some(&installation_id), &repository_id, None).await?;
    if linked.is_empty() {
        return dispatch(pool, app, parsed).await;
    }
    if parsed.event == "issues"
        && parsed.payload.get("action").and_then(Value::as_str) == Some("opened")
    {
        return issue_opened(pool, window, parsed, &repository_id, &linked).await;
    }
    if parsed.event == "pull_request"
        && parsed.payload.get("action").and_then(Value::as_str) == Some("labeled")
    {
        return Ok(GithubIngress::Acknowledged(false));
    }
    let Some(ingest) = linked_ingest(parsed, &installation_id, &repository_id) else {
        return Ok(GithubIngress::Proxy);
    };
    if let (Some(app), Some(installation_id), Some(repository), Some(sender)) = (
        app,
        metadata.installation_id,
        metadata.repository.as_deref(),
        metadata.sender.as_deref(),
    ) {
        app.collaborator_permission(installation_id, repository, sender)
            .await;
    }
    let GithubIngress::Acknowledged(ignored) = dispatch(pool, app, parsed).await? else {
        return Ok(GithubIngress::Proxy);
    };
    if record_linked(pool, window, &linked, &ingest).await? {
        Ok(GithubIngress::Acknowledged(ignored))
    } else {
        Ok(GithubIngress::Proxy)
    }
}

async fn dispatch(
    pool: &PgPool,
    app: Option<&GithubAppAuth>,
    parsed: &ParsedWebhook,
) -> Result<GithubIngress, sqlx::Error> {
    let Some(notification) = classify(parsed) else {
        return Ok(GithubIngress::Acknowledged(true));
    };
    if AUTHOR_GATED_KINDS.contains(&notification.kind.as_str())
        && !sender_authorized(app, &notification).await
    {
        return Ok(GithubIngress::Acknowledged(true));
    }
    let target = &notification.target;
    let target_key = format!(
        "change-request:{}:{}:{}",
        js_number_string(target.installation_id),
        js_number_string(target.repository_id),
        js_number_string(target.pull_request_number),
    );
    let include_terminal = notification.action == "reopened";
    let subscriptions: Vec<(Option<String>, Option<String>, Option<String>)> =
        sqlx::query_as(PULL_REQUEST_SUBSCRIPTIONS_SQL)
            .bind(target_key)
            .bind(include_terminal)
            .fetch_all(pool)
            .await?;
    for (session_id, resource_id, thread_id) in subscriptions {
        let (Some(_), Some(_), Some(thread_id)) = (
            session_id.filter(|value| !value.is_empty()),
            resource_id.filter(|value| !value.is_empty()),
            thread_id.filter(|value| !value.is_empty()),
        ) else {
            continue;
        };
        let thread_exists: Result<bool, sqlx::Error> = sqlx::query_scalar(THREAD_EXISTS_SQL)
            .bind(thread_id)
            .fetch_one(pool)
            .await;
        if thread_exists.unwrap_or(true) {
            return Ok(GithubIngress::Proxy);
        }
    }
    Ok(GithubIngress::Acknowledged(false))
}

fn linked_ingest(
    parsed: &ParsedWebhook,
    installation_id: &str,
    repository_id: &str,
) -> Option<LinkedIngest> {
    let payload = &parsed.payload;
    let action = payload.get("action")?.as_str()?;
    if text(field_object(payload, "repository")?, "full_name").is_none()
        || text(field_object(payload, "sender")?, "login").is_none()
    {
        return None;
    }
    let (number, pull_request) = match (parsed.event.as_str(), action) {
        ("issue_comment", "created") => {
            let body = field_object(payload, "comment")?.get("body")?.as_str()?;
            let first_line = body.lines().map(str::trim).find(|line| !line.is_empty());
            if first_line.is_some_and(|line| line.starts_with('@'))
                || body.contains(FACTORY_TRIAGE_COMMENT_MARKER)
            {
                return None;
            }
            (
                field_object(payload, "issue")?.get("number")?.as_u64()?,
                None,
            )
        }
        ("pull_request", "closed" | "synchronize" | "reopened") => {
            let pull_request = field_object(payload, "pull_request")?;
            (pull_request.get("number")?.as_u64()?, Some(pull_request))
        }
        _ => return None,
    };
    let head_ref = pull_request
        .and_then(|pull_request| field_object(pull_request, "head"))
        .and_then(|head| text(head, "ref"));
    let mut needles = vec![
        format!("github-issue:{number}"),
        format!("github:{repository_id}:issue:{number}"),
        format!("github-pr:{number}"),
        format!("github:{repository_id}:pull-request:{number}"),
    ];
    needles.extend(head_ref.map(str::to_owned));
    Some(LinkedIngest {
        identity: format!("{installation_id}:{}", parsed.delivery_id),
        provenance_target: format!("factory-pr-provenance:{repository_id}:{number}"),
        needles,
    })
}

async fn issue_opened(
    pool: &PgPool,
    window: &SplitWindow,
    parsed: &ParsedWebhook,
    repository_id: &str,
    linked: &[(String, String)],
) -> Result<GithubIngress, sqlx::Error> {
    let payload = &parsed.payload;
    let (Some(repository), Some(number)) = (
        field_object(payload, "repository").and_then(|repo| text(repo, "full_name")),
        field_object(payload, "issue")
            .and_then(|issue| issue.get("number"))
            .and_then(Value::as_u64),
    ) else {
        return Ok(GithubIngress::Proxy);
    };
    if window.pending() || ensure_intake_ready(pool).await.is_err() {
        return Ok(GithubIngress::Proxy);
    }
    for (org, _) in linked {
        let Some(config) = get_config(pool, org, &["github"], true)
            .await
            .ok()
            .flatten()
        else {
            return Ok(GithubIngress::Proxy);
        };
        if intake_selects(&config, repository) != Some(false) {
            return Ok(GithubIngress::Proxy);
        }
    }
    let needles = [
        format!("github-issue:{number}"),
        format!("github:{repository_id}:issue:{number}"),
    ];
    let mut conn = pool.acquire().await?;
    if related_work_item_exists(&mut conn, linked, &needles).await? {
        return Ok(GithubIngress::Proxy);
    }
    Ok(GithubIngress::Acknowledged(true))
}

fn intake_selects(config: &Value, repository: &str) -> Option<bool> {
    let Some(github) = config.get("github") else {
        return Some(false);
    };
    if !selection_enabled(github).ok()? {
        return Some(false);
    }
    let slug = repository.to_lowercase();
    let ids = selection_source_ids(github).ok()?;
    Some(ids.iter().any(|id| id.to_lowercase() == slug))
}

async fn routes_elsewhere(
    conn: &mut PgConnection,
    window: &SplitWindow,
    linked: &[(String, String)],
    needles: &[String],
) -> Result<bool, sqlx::Error> {
    if window.pending() {
        return Ok(true);
    }
    for (org, project) in linked {
        let boards: bool = sqlx::query_scalar(BOARDS_EXIST_SQL)
            .bind(org)
            .bind(project)
            .fetch_one(&mut *conn)
            .await?;
        if boards {
            return Ok(true);
        }
    }
    related_work_item_exists(conn, linked, needles).await
}

async fn related_work_item_exists(
    conn: &mut PgConnection,
    linked: &[(String, String)],
    needles: &[String],
) -> Result<bool, sqlx::Error> {
    for (org, project) in linked {
        let mentioned: bool = sqlx::query_scalar(WORK_ITEM_MENTIONED_SQL)
            .bind(org)
            .bind(project)
            .bind(needles)
            .fetch_one(&mut *conn)
            .await?;
        if mentioned {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn record_linked(
    pool: &PgPool,
    window: &SplitWindow,
    linked: &[(String, String)],
    ingest: &LinkedIngest,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let provenance: bool = sqlx::query_scalar(PROVENANCE_SUBSCRIBED_SQL)
        .bind(&ingest.provenance_target)
        .fetch_one(&mut *tx)
        .await?;
    if provenance {
        return Ok(false);
    }
    if routes_elsewhere(&mut tx, window, linked, &ingest.needles).await? {
        return Ok(false);
    }
    let now = Utc::now().trunc_subsecs(3);
    for (org, project) in linked {
        record_evaluation(&mut tx, org, project, &ingest.identity, None, None, now).await?;
    }
    tx.commit().await?;
    Ok(true)
}

async fn record_result(
    conn: &mut PgConnection,
    org: &str,
    project: &str,
    identity: &str,
    result: &Value,
    now: chrono::DateTime<Utc>,
) -> sqlx::Result<Option<String>> {
    let Some(ingress) = sqlx::query_scalar::<_, String>(RULE_INGRESS_SQL)
        .bind(org)
        .bind(project)
        .bind(identity)
        .bind(Json(result))
        .bind(now)
        .fetch_optional(&mut *conn)
        .await?
    else {
        return Ok(None);
    };
    let evaluation: String = sqlx::query_scalar(RULE_EVALUATION_SQL)
        .bind(ingress)
        .bind(now)
        .fetch_one(&mut *conn)
        .await?;
    Ok(Some(evaluation))
}

async fn record_evaluation(
    conn: &mut PgConnection,
    org: &str,
    project: &str,
    identity: &str,
    effect: Option<(
        &Value,
        &Value,
        &[factory_board_engine::decision_route::ChainLink],
    )>,
    item: Option<(&str, i32)>,
    now: chrono::DateTime<Utc>,
) -> sqlx::Result<Option<String>> {
    let (item_id, revision) = item.unzip();
    let result = json!({
        "status":"accepted","itemId":item_id,"revision":revision,"code":null,"reason":null,
        "decisions":effect.map(|(_, decision, _)| decision).as_slice()
    });
    let Some(evaluation) = record_result(conn, org, project, identity, &result, now).await? else {
        return Ok(None);
    };
    if let Some((actor, decision, chain)) = effect {
        let id = sqlx::query_scalar(
            "INSERT INTO factory_deferred_decisions
             (id,org_id,factory_project_id,evaluation_id,work_item_id,source_key,idempotency_key,
              causal_chain,actor,decision,status,attempts,delivery_generation,failure_occurrence,
              available_at,completed_at,created_at,updated_at)
             VALUES(gen_random_uuid(),$1,$2,$3,$4,$6::jsonb->>'sourceKey',$6::jsonb->>'idempotencyKey',
                $8,$5,$6,'succeeded',1,0,0,$7,$7,$7,$7) RETURNING id::text",
        )
        .bind(org)
        .bind(project)
        .bind(evaluation)
        .bind(item_id)
        .bind(actor)
        .bind(decision)
        .bind(now)
        .bind(Json(chain))
        .fetch_one(conn)
        .await?;
        return Ok(Some(id));
    }
    Ok(None)
}

struct OfflineAuthoringRetry<'a> {
    source_id: &'a str,
    org: &'a str,
    project: &'a str,
    item: &'a str,
    decision_key: &'a str,
    decision: &'a Value,
    tracking_revision: i32,
    now: chrono::DateTime<Utc>,
}

async fn queue_offline_authoring_retry(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    retry: OfflineAuthoringRetry<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        r#"INSERT INTO factory_gitlab_authoring_retries
         (decision_id,org_id,factory_project_id,evaluation_id,work_item_id,idempotency_key,
          decision,tracking_revision,status,attempts,available_at,created_at,updated_at)
         SELECT d.id,d.org_id,d.factory_project_id,d.evaluation_id,d.work_item_id,
                d.idempotency_key,d.decision,$4,'pending',0,$5,$5,$5
         FROM factory_deferred_decisions d
         JOIN factory_rule_evaluations e ON e.id::text=d.evaluation_id
         JOIN factory_rule_ingress i ON i.id::text=e.ingress_id
           AND i.org_id=d.org_id AND i.factory_project_id=d.factory_project_id
         WHERE d.id=$1::uuid AND d.org_id=$2 AND d.factory_project_id=$3
           AND d.work_item_id=$6 AND d.idempotency_key=$7 AND d.decision=$8
           AND d.status='succeeded' AND i.result->'decisions'->0=d.decision
           AND i.result->>'itemId'=d.work_item_id
         RETURNING decision_id::text"#,
    )
    .bind(retry.source_id)
    .bind(retry.org)
    .bind(retry.project)
    .bind(retry.tracking_revision)
    .bind(retry.now)
    .bind(retry.item)
    .bind(retry.decision_key)
    .bind(retry.decision)
    .fetch_one(&mut **tx)
    .await?;
    Ok(())
}

struct LinkedIngest {
    identity: String,
    provenance_target: String,
    needles: Vec<String>,
}

fn field_object<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a Map<String, Value>> {
    object.get(key)?.as_object()
}

fn text<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object.get(key)?.as_str().filter(|value| !value.is_empty())
}

async fn sender_authorized(app: Option<&GithubAppAuth>, notification: &Notification<'_>) -> bool {
    let slug = app.map(|app| app.slug.as_str());
    let identity = GithubAppIdentity::new(slug);
    if is_authorized_sender(
        notification,
        Some(&GithubContext {
            identity: &identity,
            slug,
            extra_authorized_bots: &[],
            permissions: &Prefetched(None),
        }),
    ) {
        return true;
    }
    if is_bot_sender(notification) {
        return false;
    }
    let (Some(app), Some(repository), Some(sender)) = (
        app,
        notification.metadata.repository.as_deref(),
        notification.metadata.sender.as_deref(),
    ) else {
        return false;
    };
    let looked_up = tokio::time::timeout(
        PERMISSION_CHECK_TIMEOUT,
        app.collaborator_permission(notification.target.installation_id, repository, sender),
    )
    .await
    .ok()
    .flatten();
    is_authorized_sender(
        notification,
        Some(&GithubContext {
            identity: &identity,
            slug,
            extra_authorized_bots: &[],
            permissions: &Prefetched(looked_up),
        }),
    )
}

struct Prefetched(Option<String>);

impl CollaboratorPermissions for Prefetched {
    fn collaborator_permission(&self, _: f64, _: &str, _: &str) -> Option<String> {
        self.0.clone()
    }
}

pub(super) async fn gitlab(
    Extension(feed): Extension<Arc<Feed>>,
    State(original): State<Original>,
    Extension(projects): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let secret = projects.gitlab_webhook_secret.as_str();
    let body = match to_bytes(body, WEBHOOK_BODY_LIMIT).await {
        Ok(body) => body,
        Err(_) => {
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body too large",
                &parts.headers,
            );
        }
    };
    match parse_gitlab(secret, &parts.headers, &body) {
        Ok(event) if SUPPORTED_GITLAB_WEBHOOK_EVENTS.contains(&event.event.as_str()) => {
            let metadata = normalize_gitlab_webhook_metadata(&json!({
                "event": &event.event,
                "payload": &event.payload,
            }));
            eprintln!(
                "[GitLab Webhook] {metadata} deliveryId={}",
                event.delivery_id
            );
            match gitlab_requires_original(&projects, &feed, &event).await {
                Ok(true) => route_to_ingress(original, parts, body).await,
                Ok(false) => response(StatusCode::ACCEPTED, json!({"ok":true}), &parts.headers),
                Err(error) => {
                    tracing::error!(%error, "GitLab webhook routing failed");
                    response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"internal_error","message":"GitLab webhook routing failed"}),
                        &parts.headers,
                    )
                }
            }
        }
        Ok(_) => response(
            StatusCode::ACCEPTED,
            json!({"ok":true,"ignored":true}),
            &parts.headers,
        ),
        Err(error) => response(
            gitlab_error_status(error),
            json!({"error":error.code(),"message":error.message()}),
            &parts.headers,
        ),
    }
}

pub(super) async fn proxy_or_unavailable(original: Original, request: Request) -> Response {
    if let Some(response) = disabled_response(&original, request.headers()) {
        return response;
    }
    original::proxy(State(original), request).await
}

async fn route_to_ingress(original: Original, parts: Parts, body: Bytes) -> Response {
    proxy_or_unavailable(original, Request::from_parts(parts, Body::from(body))).await
}

fn disabled_response(original: &Original, headers: &HeaderMap) -> Option<Response> {
    matches!(original, Original::Disabled).then(|| {
        native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error":"native_route_unavailable"}),
            headers,
        )
    })
}

fn error_response(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    response(
        status,
        json!({"error":"bad_request","message":message}),
        headers,
    )
}

fn parse_gitlab(
    secret: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<ParsedGitLabWebhook, GitLabWebhookRequestError> {
    let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    parse_gitlab_webhook(
        secret,
        GitLabWebhookHeaders {
            event: text("x-gitlab-event"),
            token: text("x-gitlab-token"),
            webhook_id: text("webhook-id"),
            idempotency_key: text("idempotency-key"),
            gitlab_webhook_uuid: text("x-gitlab-webhook-uuid"),
            gitlab_event_uuid: text("x-gitlab-event-uuid"),
            instance: text("x-gitlab-instance"),
        },
        body,
    )
}

fn gitlab_repository(event: &ParsedGitLabWebhook) -> Option<(String, String, &str)> {
    event_name(event)?;
    let payload = &event.payload;
    nonempty_string(&payload["project"]["path_with_namespace"])?;
    let username = nonempty_string(&payload["user_username"])
        .or_else(|| nonempty_string(&payload["user"]["username"]))?;
    let project = payload["project"]["id"].as_f64().filter(|id| *id != 0.0)?;
    let host = gitlab_webhook_host(event).filter(|h| !h.is_empty())?;
    Some((host, js_number_string(project), username))
}

async fn resolve_gitlab_actor(
    storage: &ProjectReads,
    event: &ParsedGitLabWebhook,
    host: &str,
    repository: &str,
    username: &str,
    decision: &mut Value,
) -> Value {
    let mut trusted = false;
    let mut factory_authored = false;
    if let Some(client) = storage.gitlab.as_ref().filter(|client| client.serves(host))
        && let Some(iid) = event.payload["object_attributes"]["iid"].as_u64()
    {
        let kind = if decision["source"] == "gitlab-pr" {
            "merge_requests"
        } else {
            "issues"
        };
        let author = match factory_gitlab::gitlab_rules::embedded_author(&event.payload, username) {
            Some(author) => Some(author.to_owned()),
            None => client.webhook_author(host, repository, kind, iid).await,
        };
        (trusted, factory_authored) = client.webhook_actor(host, repository, username).await;
        if let Some(author) = author {
            let can_write = if author == username {
                trusted
            } else {
                client.webhook_actor(host, repository, &author).await.0
            };
            decision["metadata"]["author"] = json!(author);
            decision["metadata"]["authorTrusted"] = json!(can_write);
        }
    }
    json!({"type":"gitlab","username":username,"trusted":trusted,"factoryAuthored":factory_authored})
}

struct GitlabPlan<'a> {
    org: &'a str,
    project: &'a str,
    decision: Value,
    proposal: Option<Value>,
    site: Placement,
    evaluator: &'static str,
}

async fn gitlab_plan<'a>(
    pool: &PgPool,
    org: &'a str,
    project: &'a str,
    arrival: &Value,
    trusted: bool,
) -> Result<Option<GitlabPlan<'a>>, OrderError> {
    let mut decision = arrival.clone();
    if trusted
        && decision["metadata"]["authorTrusted"] == true
        && let Some(created) = decision["metadata"]["sourceCreatedAt"]
            .as_str()
            .and_then(factory_decisions::js_date::parse_js_date)
    {
        let start: chrono::DateTime<Utc> = sqlx::query_scalar(
            "SELECT created_at FROM factory_projects WHERE org_id=$1 AND id=$2::uuid",
        )
        .bind(org)
        .bind(project)
        .fetch_one(pool)
        .await?;
        decision["metadata"]["autoStartCandidate"] = json!(created > start.timestamp_millis());
    }
    let ordered = uses_intake_order(pool, org, project).await?;
    let Some(Resolution::Placed(site)) =
        resolve_for(pool, org, project, &decision, ordered).await?
    else {
        return Ok(None);
    };
    if site.board != "work" || site.initial != "intake" {
        return Ok(None);
    }
    let proposal = if site.cold && site.destination == site.initial {
        None
    } else if site.destination == "pr-review" && decision["source"] == "gitlab-pr" {
        let runner: Option<Value> = sqlx::query_scalar("SELECT b.runner FROM factory_board_phases b JOIN factory_projects p ON p.id::text=b.factory_project_id AND p.org_id=b.org_id
                WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.board_key='work' AND b.phase_key='pr-review'
                AND b.kind='working' AND NOT b.auto_start AND NOT p.auto_run_enabled AND b.runner IS NOT NULL")
                .bind(org).bind(project).fetch_optional(pool).await?;
        if runner.as_ref().is_none_or(|runner| {
            !super::factory_work_item_transition_store::supported_runner(runner)
        }) {
            return Ok(None);
        }
        runner
    } else {
        return Ok(None);
    };
    Ok(Some(GitlabPlan {
        org,
        project,
        decision,
        proposal,
        site,
        evaluator: if ordered {
            "intake-order"
        } else {
            "route-list"
        },
    }))
}

async fn gitlab_requires_original(
    storage: &ProjectReads,
    feed: &Feed,
    event: &ParsedGitLabWebhook,
) -> Result<bool, OrderError> {
    if gitlab_intake_requires_original(storage, feed, event).await? {
        return Ok(true);
    }
    delivery::dispatch(storage, event).await?;
    Ok(false)
}

fn owns_gitlab_branch(issue: Option<&str>, host: &str, project: &str) -> bool {
    let Some(reference) =
        issue.and_then(|key| decode_issue_reference(key.strip_prefix("issue:").unwrap_or(key)))
    else {
        return true;
    };
    reference.source.project_id == project
        && reference
            .source
            .host
            .as_deref()
            .is_none_or(|source| normalize_subscription_host(source) == host)
}

#[derive(sqlx::FromRow)]
struct BranchOwner {
    id: String,
    revision: i32,
    board: String,
    compatible: bool,
    issue: Option<String>,
}

fn gitlab_note_decision(payload: &Value, role: &str, identity: &str, host: &str) -> Option<Value> {
    let mr = &payload["merge_request"];
    let note = &payload["object_attributes"];
    note["id"].as_u64().filter(|id| *id > 0)?;
    nonempty_string(&mr["title"])?;
    let iid = mr["iid"].as_u64().filter(|iid| *iid > 0)?;
    if mr["state"] == "closed" || mr["state"] == "merged" {
        return None;
    }
    let author = nonempty_string(&payload["user"]["username"]).unwrap_or("Someone");
    let path = nonempty_string(&payload["project"]["path_with_namespace"])?;
    let url = [&note["url"], &mr["url"], &mr["web_url"]]
        .into_iter()
        .find_map(nonempty_string)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("https://{host}/{path}/-/merge_requests/{iid}"));
    Some(json!({
        "type":"sendMessage","role":role,"priority":"high",
        "idempotencyKey":format!("{identity}:address-merge-request-comment"),
        "message":format!("{author} commented on GitLab merge request !{iid} ({url}). Read the comment, address it if you agree, and push the fixes to the merge-request branch. Reply in GitLab to anything you are deliberately not changing.")
    }))
}

fn gitlab_mr_target<'a>(
    event: &'a ParsedGitLabWebhook,
    host: &str,
) -> Option<(String, Option<&'a str>)> {
    let id = event.payload["project"]["id"].as_number()?;
    let (_, key) = route_source_keys(host, id, event).ok()?;
    let mr = if event.event == "Note Hook" {
        &event.payload["merge_request"]
    } else {
        &event.payload["object_attributes"]
    };
    let branch = nonempty_string(&mr["source_branch"]).filter(|_| {
        mr["source_project_id"]
            .as_number()
            .is_none_or(|source| source == id)
    });
    Some((key?, branch))
}

async fn branch_owners(
    conn: &mut PgConnection,
    (org, project): (&str, &str),
    (host, repository): (&str, &str),
    branch: &str,
    key: &str,
) -> sqlx::Result<Vec<BranchOwner>> {
    let mut owners = sqlx::query_as::<_, BranchOwner>(GITLAB_BRANCH_OWNERS_SQL)
        .bind(org)
        .bind(project)
        .bind(branch)
        .bind(key)
        .fetch_all(conn)
        .await?;
    owners.retain(|owner| owns_gitlab_branch(owner.issue.as_deref(), host, repository));
    Ok(owners)
}

struct GitlabMessage<'a> {
    org: &'a str,
    project: &'a str,
    identity: &'a str,
    username: &'a str,
    branch: &'a str,
    item: &'a str,
    revision: i32,
    tracking_revision: Option<i32>,
    role: &'a str,
    decision: Value,
}

impl GitlabMessage<'_> {
    async fn send(
        self,
        mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
        storage: &ProjectReads,
        board: factory_boards::Board,
        changed: Option<&Feed>,
    ) -> Result<bool, OrderError> {
        let Self {
            org,
            project,
            identity,
            username,
            branch,
            item,
            revision,
            tracking_revision,
            role,
            decision,
        } = self;
        let actor =
            json!({"type":"gitlab","username":username,"trusted":true,"factoryAuthored":false});
        let Some(source_id) = record_evaluation(
            &mut tx,
            org,
            project,
            identity,
            Some((&actor, &decision, &[])),
            Some((item, revision)),
            Utc::now().trunc_subsecs(3),
        )
        .await?
        else {
            return Ok(false);
        };
        let response = match authoring::target(item, &mut tx, storage, org, project, branch, role)
            .await?
        {
            Some(authoring::Target::Active(active)) => {
                let Some(content) = active
                    .deliver(&mut tx, board, role, &decision, source_id)
                    .await?
                else {
                    return Ok(true);
                };
                Some((active, content))
            }
            Some(authoring::Target::Offline) => {
                if changed.is_none() && !message_is_high_priority(&decision) {
                    return Ok(true);
                }
                if let Some(tracking_revision) = tracking_revision {
                    let Some(decision_key) = decision["idempotencyKey"].as_str() else {
                        return Ok(true);
                    };
                    queue_offline_authoring_retry(
                        &mut tx,
                        OfflineAuthoringRetry {
                            source_id: &source_id,
                            org,
                            project,
                            item,
                            decision_key,
                            decision: &decision,
                            tracking_revision,
                            now: Utc::now().trunc_subsecs(3),
                        },
                    )
                    .await?;
                } else {
                    sqlx::query("UPDATE factory_deferred_decisions SET status='pending',attempts=0,completed_at=NULL
                    WHERE id=$1::uuid AND org_id=$2 AND factory_project_id=$3")
                    .bind(source_id).bind(org).bind(project).execute(&mut *tx).await?;
                }
                None
            }
            Some(authoring::Target::Inactive) if message_is_high_priority(&decision) => None,
            _ => return Ok(true),
        };
        tx.commit().await?;
        if let Some(feed) = changed {
            feed.touch(project);
        }
        if let Some((active, content)) = response {
            active.respond(storage, &content).await?;
        }
        Ok(false)
    }
}

async fn gitlab_comment_requires_original(
    storage: &ProjectReads,
    event: &ParsedGitLabWebhook,
    targets: &[(String, String)],
    identity: &str,
    host: &str,
    repository: &str,
    username: &str,
) -> Result<bool, OrderError> {
    let Some((key, branch)) = gitlab_mr_target(event, host) else {
        return Ok(true);
    };
    let note = &event.payload["object_attributes"];
    let (trusted, factory_authored) = match (branch, storage.gitlab.as_ref()) {
        (Some(_), Some(client)) if client.serves(host) => {
            client.webhook_actor(host, repository, username).await
        }
        _ => (false, false),
    };
    let mut tx = storage.pool.begin().await?;
    if let Some(branch) = branch {
        for (org, project) in targets {
            let mut owners =
                branch_owners(&mut tx, (org, project), (host, repository), branch, &key)
                    .await?
                    .into_iter();
            let Some(owner) = owners.next() else { continue };
            if targets.len() != 1
                || owners.next().is_some()
                || !trusted
                || factory_authored
                || owner.board != "work"
                || !owner.compatible
            {
                return Ok(true);
            }
            let Some((board, role)) = authoring::work_board(&mut tx, org, project).await? else {
                return Ok(true);
            };
            let Some(decision) = gitlab_note_decision(&event.payload, &role, identity, host) else {
                return Ok(true);
            };
            return GitlabMessage {
                org,
                project,
                identity,
                username,
                branch,
                item: &owner.id,
                revision: owner.revision,
                tracking_revision: None,
                role: &role,
                decision,
            }
            .send(tx, storage, board, None)
            .await;
        }
    }
    let card = if let [(org, project)] = targets
        && branch.is_some()
        && note["note"].is_string()
        && note["url"].is_string()
        && note["id"].is_number()
    {
        let mut cards: Vec<(String, i32)> = sqlx::query_as(GITLAB_OWN_MR_CARD_SQL)
            .bind(org)
            .bind(project)
            .bind(&key)
            .fetch_all(&mut *tx)
            .await?;
        if cards.len() > 1 {
            return Ok(true);
        }
        cards.pop()
    } else {
        None
    };
    if card.is_none() && related_work_item_exists(&mut tx, targets, &[key]).await? {
        return Ok(true);
    }
    let now = Utc::now().trunc_subsecs(3);
    let item = card.as_ref().map(|(id, revision)| (id.as_str(), *revision));
    for (org, project) in targets {
        record_evaluation(&mut tx, org, project, identity, None, item, now).await?;
    }
    tx.commit().await?;
    Ok(false)
}

async fn gitlab_intake_requires_original(
    storage: &ProjectReads,
    feed: &Feed,
    event: &ParsedGitLabWebhook,
) -> Result<bool, OrderError> {
    let pool = &storage.pool;
    let Some((host, repository, username)) = gitlab_repository(event) else {
        return Ok(false);
    };
    let source = encode_canonical_source_id(&host, &repository);
    let projects = linked_projects(pool, "gitlab", None, &repository, Some(&host)).await?;
    let mut targets = Vec::new();
    for (org, project) in projects {
        super::factory_intake_registry::registry_snapshot(pool, &org, &project).await?;
        ensure_intake_ready(pool).await?;
        let Some(config) = get_config(pool, &org, &["gitlab"], true).await? else {
            return Ok(true);
        };
        let selection = &config["gitlab"];
        if !selection_enabled(selection)?
            || !selection_source_ids(selection)?.contains(&source.as_str())
        {
            continue;
        }
        let bound: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM intake_source_subscriptions WHERE org_id=$1
             AND factory_project_id=$2 AND integration_id='gitlab' AND source_id=$3)",
        )
        .bind(&org)
        .bind(&project)
        .bind(&source)
        .fetch_one(pool)
        .await?;
        if bound {
            targets.push((org, project));
        }
    }
    if targets.is_empty() {
        return Ok(false);
    }
    if storage.split_window.pending() {
        return Ok(true);
    }
    targets.sort_unstable();
    targets.dedup();
    let identity = format!("gitlab:{repository}:{}", event.delivery_id);
    if let Some(name @ ("mergeRequestClosed" | "mergeRequestUpdated" | "mergeRequestMerged")) =
        event_name(event)
    {
        return attached::apply(
            storage,
            feed,
            &targets,
            (&host, &repository, username),
            &identity,
            name,
            event,
        )
        .await;
    }
    if event_name(event) == Some("mergeRequestCommented") {
        return gitlab_comment_requires_original(
            storage,
            event,
            &targets,
            &identity,
            &host,
            &repository,
            username,
        )
        .await;
    }
    let Some(mut decision) = untrusted_arrival(event, &host, username, &identity) else {
        return Ok(true);
    };
    let actor =
        resolve_gitlab_actor(storage, event, &host, &repository, username, &mut decision).await;
    let Ok(arrival) = super::factory_intake_route_again_arrival::normalize(decision) else {
        return Ok(true);
    };
    let arrival = arrival.value();
    let Some(key) = Source::linked(arrival) else {
        return Ok(true);
    };
    let Some(attempt) = arrival["idempotencyKey"].as_str() else {
        return Ok(true);
    };
    if arrival["source"] == "gitlab-pr"
        && event.payload["object_attributes"]["description"]
            .as_str()
            .is_some_and(|body| body.contains('#'))
    {
        return Ok(true);
    }
    let mut plans = Vec::new();
    for (org, project) in &targets {
        let Some(plan) = gitlab_plan(pool, org, project, arrival, actor["trusted"] == true).await?
        else {
            return Ok(true);
        };
        plans.push(plan);
    }
    let now = Utc::now().trunc_subsecs(3);
    let mut tx = pool.begin().await?;
    let mut changed = Vec::new();
    for plan in &plans {
        let GitlabPlan {
            org,
            project,
            decision: arrival,
            proposal,
            site,
            evaluator,
        } = plan;
        key.lock(&mut tx, org, project).await?;
        if record_evaluation(
            &mut tx,
            org,
            project,
            &identity,
            Some((&actor, arrival, &[])),
            None,
            now,
        )
        .await?
        .is_none()
        {
            let replay: bool = sqlx::query_scalar(
                "SELECT result->>'status'='accepted' AND result->'decisions'->0->>'sourceKey'=$4
                 FROM factory_rule_ingress WHERE org_id=$1 AND factory_project_id=$2 AND identity=$3",
            )
                .bind(org).bind(project).bind(&identity).bind(key.key).fetch_one(&mut *tx).await?;
            if !replay || key.ownership(&mut tx, org, project).await? != SourceOwnership::Linked {
                return Ok(true);
            }
            continue;
        }
        if key.ownership(&mut tx, org, project).await? != SourceOwnership::Unlinked {
            return Ok(true);
        }
        if let Some(branch) = nonempty_string(&arrival["metadata"]["headBranch"]) {
            let authored: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM factory_board_items b, jsonb_each(b.sessions) s
                 WHERE b.org_id=$1 AND b.factory_project_id=$2 AND s.value->>'branch'=$3)",
            )
            .bind(org)
            .bind(project)
            .bind(branch)
            .fetch_one(&mut *tx)
            .await?;
            if authored {
                return Ok(true);
            }
        }
        history(&mut tx, org, project, arrival, evaluator, Ok(site), now).await?;
        let filed = file(
            &mut tx,
            &Filing {
                org,
                project,
                attempt,
                board: &site.board,
                route: &site.route,
                initial: &site.initial,
                destination: &site.destination,
                arrival,
                proposal: proposal.as_ref(),
            },
            now,
        )
        .await?;
        resolve_source(&mut tx, org, project, key.key, now).await?;
        bump_board_version(&mut *tx, org, project).await?;
        changed.push((org, project, arrival, site, filed));
    }
    tx.commit().await?;
    for (org, project, arrival, site, filed) in changed {
        super::factory_intake_route_again_worker::audit_movement(
            pool, org, project, arrival, site, filed,
        )
        .await;
        feed.touch(project);
    }
    Ok(false)
}

#[path = "factory-gitlab-attached.rs"]
mod attached;
#[path = "factory-gitlab-authoring.rs"]
pub(super) mod authoring;
#[path = "factory-gitlab-delivery.rs"]
mod delivery;
pub(crate) use delivery::run as run_notifications;

fn github_log(metadata: &Metadata) -> String {
    let mut fields = json!({
        "event": metadata.event,
        "action": metadata.action,
        "deliveryId": metadata.delivery_id,
        "repository": metadata.repository,
        "repositoryId": metadata.repository_id,
        "issueNumber": metadata.issue_number,
        "pullRequestNumber": metadata.pull_request_number,
        "sender": metadata.sender,
        "senderType": metadata.sender_type,
        "installationId": metadata.installation_id,
    });
    if let Value::Object(map) = &mut fields {
        map.retain(|_, value| !value.is_null());
    }
    let mut line = String::new();
    mastra_contracts::js_json::write_js_value(&fields, &mut line);
    line
}

fn nonempty_string(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn gitlab_error_status(error: GitLabWebhookRequestError) -> StatusCode {
    match error.status() {
        401 => StatusCode::UNAUTHORIZED,
        _ => StatusCode::BAD_REQUEST,
    }
}

fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn response(status: StatusCode, body: Value, headers: &HeaderMap) -> Response {
    native_json(status, body, headers)
}
#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use axum::extract::Request;
    use axum::http::StatusCode;
    use chrono::{SubsecRound as _, Utc};
    use factory_dispatcher::effects::{
        DecisionEffects, DecisionStore, DispatchAttempt, SystemClock, dispatch_decision,
    };
    use mastra_contracts::factory_dispatch_errors::FailureCode;
    use mastra_contracts::factory_dispatch_settle::AttemptError;
    use mastra_pg::factory_dispatch_settle::Admission;
    use mastra_pg::factory_dispatch_settle::PgGitlabAuthoringRetryStore;
    use serde_json::{Value, json};

    use crate::original::Original;

    use super::{
        OfflineAuthoringRetry, gitlab_note_decision, message_is_high_priority, owns_gitlab_branch,
        proxy_or_unavailable, queue_offline_authoring_retry, record_evaluation,
    };

    struct NativeNoProviderEffects;

    impl DecisionEffects for NativeNoProviderEffects {
        async fn admit(
            &self,
            _: &mastra_pg::factory_dispatch_leases::DeferredDecisionRow,
        ) -> Result<Admission, AttemptError> {
            Ok(Admission::Execute)
        }

        async fn prepare(
            &self,
            _: &mastra_pg::factory_dispatch_leases::DeferredDecisionRow,
        ) -> Result<(), AttemptError> {
            Ok(())
        }

        async fn execute(
            &self,
            _: &mastra_pg::factory_dispatch_leases::DeferredDecisionRow,
            _: i64,
        ) -> Result<(), AttemptError> {
            Ok(())
        }
    }

    #[test]
    fn gitlab_priority_uses_javascript_nullish_default() {
        assert!(message_is_high_priority(&json!({})));
        assert!(message_is_high_priority(&json!({"priority":null})));
        assert!(message_is_high_priority(&json!({"priority":"high"})));
        for value in [
            json!(false),
            json!(0),
            json!("low"),
            json!({"level":"high"}),
            json!([]),
        ] {
            assert!(!message_is_high_priority(&json!({"priority":value})));
        }
    }

    #[tokio::test]
    async fn offline_authoring_retry_survives_restart_and_stays_hidden_from_old_claims()
    -> Result<(), Box<dyn std::error::Error>> {
        let database = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let pool = sqlx::PgPool::connect(&database.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        let actor =
            json!({"type":"gitlab","username":"bot","trusted":true,"factoryAuthored":false});
        let decision = json!({
            "type":"sendMessage",
            "role":"work",
            "idempotencyKey":"gitlab:99:assess-work-completion",
            "message":"Assess completion."
        });
        let now = Utc::now().trunc_subsecs(3);
        let card_id = "9f200000-0000-4000-8000-000000000001";
        sqlx::query(
            "INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at) \
             VALUES ('9f210000-0000-4000-8000-000000000001','local','project','No-op merge', $1,$1)",
        )
        .bind(now)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages, \
             stage_history,sessions,created_by,created_at,updated_at,revision) \
             VALUES ($1::uuid,'local','project','9f210000-0000-4000-8000-000000000001', \
             'work','[\"todo\"]','[]','{}','local',$2,$2,7)",
        )
        .bind(card_id)
        .bind(now)
        .execute(&pool)
        .await?;
        let mut tx = pool.begin().await?;
        let id = record_evaluation(
            &mut tx,
            "local",
            "project",
            "gitlab:99:merge-request-merged",
            Some((&actor, &decision, &[])),
            Some((card_id, 7)),
            now,
        )
        .await?
        .ok_or("expected first delivery to create a decision")?;
        queue_offline_authoring_retry(
            &mut tx,
            OfflineAuthoringRetry {
                source_id: &id,
                org: "local",
                project: "project",
                item: card_id,
                decision_key: "gitlab:99:assess-work-completion",
                decision: &decision,
                tracking_revision: 7,
                now,
            },
        )
        .await?;
        tx.commit().await?;

        let mut duplicate = pool.begin().await?;
        let duplicate_id = record_evaluation(
            &mut duplicate,
            "local",
            "project",
            "gitlab:99:merge-request-merged",
            Some((&actor, &decision, &[])),
            Some((card_id, 7)),
            now,
        )
        .await?;
        assert!(duplicate_id.is_none());
        duplicate.commit().await?;
        let rows: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM factory_gitlab_authoring_retries WHERE decision_id=$1::uuid",
        )
        .bind(&id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(rows, 1);

        let legacy = mastra_pg::factory_dispatch_leases::claim_gitlab_authoring(
            &pool,
            mastra_pg::factory_dispatch_leases::LeaseClaim {
                owner_id: "old-worker",
                now_ms: now.timestamp_millis(),
                lease_expires_at_ms: now.timestamp_millis() + 30_000,
                limit: 1,
            },
            "local",
        )
        .await?;
        assert!(legacy.is_empty());

        pool.close().await;
        let pool = sqlx::PgPool::connect(&database.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        assert_eq!(
            crate::fresh_schema::authoring_retry_rollback_state(&pool).await?,
            crate::fresh_schema::AuthoringRetryRollbackState::Blocked
        );
        let row = mastra_pg::factory_dispatch_leases::claim_gitlab_authoring_retries(
            &pool,
            mastra_pg::factory_dispatch_leases::LeaseClaim {
                owner_id: "native-worker",
                now_ms: now.timestamp_millis(),
                lease_expires_at_ms: now.timestamp_millis() + 30_000,
                limit: 1,
            },
            "local",
        )
        .await?
        .pop()
        .ok_or("native retry worker did not recover the pending row")?;
        assert_eq!(row.id, id);
        assert_eq!(row.status, "leased");
        assert_eq!(row.attempts, 1);
        let store = PgGitlabAuthoringRetryStore { pool: &pool };
        let identity = mastra_pg::factory_dispatch_leases::LeaseIdentity {
            id: &id,
            org_id: "local",
            factory_project_id: "project",
            owner_id: "native-worker",
        };
        assert!(
            store
                .renew(
                    identity,
                    now.timestamp_millis() + 60_000,
                    now.timestamp_millis()
                )
                .await?
        );
        assert!(
            store
                .postpone(identity, now.timestamp_millis(), now.timestamp_millis())
                .await?
        );
        let row = mastra_pg::factory_dispatch_leases::claim_gitlab_authoring_retries(
            &pool,
            mastra_pg::factory_dispatch_leases::LeaseClaim {
                owner_id: "native-worker",
                now_ms: now.timestamp_millis(),
                lease_expires_at_ms: now.timestamp_millis() + 30_000,
                limit: 1,
            },
            "local",
        )
        .await?
        .pop()
        .ok_or("postponed retry did not become claimable")?;
        assert_eq!(row.attempts, 1);
        assert!(
            store
                .fail(
                    identity,
                    mastra_pg::factory_dispatch_leases::DecisionFailure {
                        terminal: true,
                        advance_delivery_generation: false,
                        available_at_ms: now.timestamp_millis(),
                        last_error: Some("Bound Factory session not found."),
                        failure_code: Some(FailureCode::RunFailed.as_str()),
                        now_ms: now.timestamp_millis(),
                    },
                )
                .await?
        );
        assert_eq!(
            crate::fresh_schema::authoring_retry_rollback_state(&pool).await?,
            crate::fresh_schema::AuthoringRetryRollbackState::Blocked
        );
        sqlx::query(
            "UPDATE factory_gitlab_authoring_retries SET status='pending', attempts=0, \
             available_at=to_timestamp($2::float8/1000) WHERE decision_id=$1::uuid",
        )
        .bind(&id)
        .bind(Utc::now().timestamp_millis() as f64)
        .execute(&pool)
        .await?;
        let row = mastra_pg::factory_dispatch_leases::claim_gitlab_authoring_retries(
            &pool,
            mastra_pg::factory_dispatch_leases::LeaseClaim {
                owner_id: "native-worker",
                now_ms: Utc::now().timestamp_millis(),
                lease_expires_at_ms: Utc::now().timestamp_millis() + 30_000,
                limit: 1,
            },
            "local",
        )
        .await?
        .pop()
        .ok_or("manually retried sidecar row was not claimable")?;
        assert_eq!(row.status, "leased");
        let clock = SystemClock;
        let settled = dispatch_decision(
            &store,
            &NativeNoProviderEffects,
            &row,
            DispatchAttempt {
                owner_id: "native-worker",
                cycle_now_ms: Utc::now().timestamp_millis(),
                clock: &clock,
                lease_ms: 30_000,
            },
        )
        .await;
        assert!(settled.is_ok());
        let base_status: String =
            sqlx::query_scalar("SELECT status FROM factory_deferred_decisions WHERE id=$1::uuid")
                .bind(&id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(base_status, "succeeded");
        assert_eq!(
            crate::fresh_schema::authoring_retry_rollback_state(&pool).await?,
            crate::fresh_schema::AuthoringRetryRollbackState::Compatible
        );
        sqlx::query(
            "UPDATE factory_gitlab_authoring_retries SET status='proposed', failure_occurrence=0, \
             failure_code='run_failed', last_error='retry exhausted', completed_at=now() \
             WHERE decision_id=$1::uuid",
        )
        .bind(&id)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_attention_receipts \
             (id,org_id,factory_project_id,user_id,kind,source_id,occurrence,state,read_at,created_at,updated_at) \
             VALUES (gen_random_uuid(),'local','project','local','automation-proposed',$1,0,'read',$2,$2,$2)",
        )
        .bind(&id)
        .bind(now)
        .execute(&pool)
        .await?;
        let move_plan = crate::units::factory_intake_reroute_store::PlannedMove {
            id: card_id.to_owned(),
            revision: 7,
            expected_board: Some("work".to_owned()),
            raw_board: Some("work".to_owned()),
            from_phase: "todo".to_owned(),
            to: "work".to_owned(),
            to_phase: "done".to_owned(),
            route: "native-test".to_owned(),
        };
        let start = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let move_start = start.clone();
        let move_pool = pool.clone();
        let move_feed = crate::units::factory_feed_events::Feed::default();
        let mover = async move {
            move_start.wait().await;
            crate::units::factory_intake_reroute_store::move_card(
                &move_pool, "local", "project", "local", &move_plan, false, &move_feed,
            )
            .await
        };
        let approve_start = start.clone();
        let approve_pool = pool.clone();
        let approval_id = id.clone();
        let approval_path = crate::units::factory_decision_actions::DecisionPath {
            id: "project".to_owned(),
            decision_id: approval_id.clone(),
        };
        let approver = async move {
            approve_start.wait().await;
            let mut tx = approve_pool.begin().await?;
            let decision = crate::units::factory_decision_actions::settle_proposal(
                &mut tx,
                &approval_path,
                &crate::units::factory_decision_actions::APPROVE,
                true,
            )
            .await?;
            let approved = if let Some(decision) = decision {
                if crate::units::factory_decision_actions::arm_card(&mut tx, card_id, &decision)
                    .await?
                {
                    Some(true)
                } else {
                    tx.rollback().await?;
                    return Ok::<Option<bool>, sqlx::Error>(None);
                }
            } else {
                None
            };
            tx.commit().await?;
            Ok::<Option<bool>, sqlx::Error>(approved)
        };
        let (moved, approved) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(mover, approver)
        })
        .await?;
        assert!(moved?);
        let approved = approved?;
        let board_revision: i32 =
            sqlx::query_scalar("SELECT revision FROM factory_board_items WHERE id=$1::uuid")
                .bind(card_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(board_revision, 8);
        let receipts: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM factory_attention_receipts WHERE source_id=$1 AND kind='automation-proposed'",
        )
        .bind(&id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(receipts, 0);
        let base_status: String =
            sqlx::query_scalar("SELECT status FROM factory_deferred_decisions WHERE id=$1::uuid")
                .bind(&id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(base_status, "succeeded");
        let retry_status: String = sqlx::query_scalar(
            "SELECT status FROM factory_gitlab_authoring_retries WHERE decision_id=$1::uuid",
        )
        .bind(&id)
        .fetch_one(&pool)
        .await?;
        assert!(matches!(retry_status.as_str(), "pending" | "superseded"));
        assert_eq!(approved.is_some(), retry_status == "pending");
        sqlx::query(
            "UPDATE factory_gitlab_authoring_retries SET status='proposed', completed_at=NULL \
             WHERE decision_id=$1::uuid",
        )
        .bind(&id)
        .execute(&pool)
        .await?;
        let path = crate::units::factory_decision_actions::DecisionPath {
            id: "project".to_owned(),
            decision_id: id.clone(),
        };
        let mut tx = pool.begin().await?;
        let stale_approval = crate::units::factory_decision_actions::settle_proposal(
            &mut tx,
            &path,
            &crate::units::factory_decision_actions::APPROVE,
            true,
        )
        .await?;
        assert!(stale_approval.is_none());
        tx.commit().await?;
        let retry_status: String = sqlx::query_scalar(
            "SELECT status FROM factory_gitlab_authoring_retries WHERE decision_id=$1::uuid",
        )
        .bind(&id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(retry_status, "proposed");
        sqlx::query(
            "UPDATE factory_gitlab_authoring_retries SET status='failed', failure_occurrence=1, \
             failure_code='run_failed', last_error='retry exhausted', completed_at=now() \
             WHERE decision_id=$1::uuid",
        )
        .bind(&id)
        .execute(&pool)
        .await?;
        let superseded =
            mastra_pg::factory_run_bindings::supersede_terminal_decisions_for_work_item(
                &pool,
                mastra_pg::factory_run_bindings::TerminalDecisionSupersession {
                    org_id: "local",
                    factory_project_id: "project",
                    work_item_id: card_id,
                    superseded_at_ms: Utc::now().timestamp_millis(),
                },
            )
            .await?;
        assert_eq!(superseded.failed_updated, 1);
        let retry_status: String = sqlx::query_scalar(
            "SELECT status FROM factory_gitlab_authoring_retries WHERE decision_id=$1::uuid",
        )
        .bind(&id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(retry_status, "superseded");
        assert_eq!(
            crate::fresh_schema::authoring_retry_rollback_state(&pool).await?,
            crate::fresh_schema::AuthoringRetryRollbackState::Compatible
        );
        Ok(())
    }

    #[test]
    fn github_log_matches_installed_webhook_metadata() -> serde_json::Result<()> {
        for line in include_str!("../app/tests/fixtures/github-webhook-metadata.jsonl").lines() {
            let case: Value = serde_json::from_str(line)?;
            let input: Value = serde_json::from_str(case["input"].as_str().unwrap())?;
            let metadata = super::normalize(
                input["event"].as_str().unwrap(),
                input["deliveryId"].as_str().unwrap(),
                input["payload"].as_object().unwrap(),
            );
            assert_eq!(super::github_log(&metadata), case["expected"]);
        }
        Ok(())
    }

    #[test]
    fn gitlab_authoring_note_matches_recorded_rule() -> serde_json::Result<()> {
        let mut capture: Value = serde_json::from_str(include_str!(
            "../app/tests/fixtures/gitlab-authoring-note.json"
        ))?;
        let decide = |payload: &Value| {
            gitlab_note_decision(
                payload,
                "work",
                "gitlab:99:note-authoring",
                "127.0.0.1:44123",
            )
        };
        assert_eq!(
            decide(&capture["payload"]).as_ref(),
            Some(&capture["decision"])
        );
        for state in ["merged", "closed"] {
            capture["payload"]["merge_request"]["state"] = json!(state);
            assert_eq!(decide(&capture["payload"]), None);
        }
        Ok(())
    }

    #[test]
    fn gitlab_issue_ownership_excludes_foreign_branches() {
        let issue = mastra_contracts::gitlab_reference::encode_issue_reference(&json!({
            "host": "gitlab.example", "projectId": "99", "issueIid": 7
        }))
        .unwrap();
        let key = format!("issue:{issue}");
        assert!(owns_gitlab_branch(Some(&key), "gitlab.example", "99"));
        assert!(owns_gitlab_branch(None, "gitlab.example", "99"));
        assert!(!owns_gitlab_branch(Some(&issue), "other.example", "99"));
        assert!(!owns_gitlab_branch(Some(&key), "gitlab.example", "100"));
    }

    #[tokio::test]
    async fn disabled_original_returns_native_unavailable_response()
    -> Result<(), Box<dyn std::error::Error>> {
        let response = proxy_or_unavailable(Original::Disabled, Request::new(Body::empty())).await;
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
        let body = to_bytes(response.into_body(), 1_024).await?;
        assert_eq!(
            serde_json::from_slice::<Value>(&body)?,
            json!({"error":"native_route_unavailable"})
        );
        Ok(())
    }
}
