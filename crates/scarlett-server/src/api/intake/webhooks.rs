use axum::body::to_bytes;
use axum::extract::{Extension, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{SubsecRound as _, Utc};
use serde_json::{Map, Value, json};
use std::time::Duration;

use super::feed_events::{Feed, bump_board_version};
use super::intake_config::get_config;
use super::intake_init::{selection_enabled, selection_source_ids};
use super::intake_order_routes::OrderError;
use super::intake_order_store::uses_intake_order;
use super::intake_route_again::{Resolution, Source, SourceOwnership, resolve_for};
use super::intake_route_again_file::{Filing, file};
use super::intake_route_again_queue::{history, resolve_source};
use super::github_collaborator::GithubAppAuth;
use super::{ProjectReads, native_json};
use scarlett_core::contracts::gitlab_reference::{
    decode_issue_reference, encode_canonical_source_id,
};
use scarlett_core::contracts::gitlab_subscription_key::{
    merge_request_target_key, normalize_subscription_host,
};
use scarlett_core::contracts::gitlab_webhook_metadata::normalize_gitlab_webhook_metadata;
use scarlett_core::contracts::gitlab_webhook_request::{
    GitLabWebhookHeaders, GitLabWebhookRequestError, ParsedGitLabWebhook, parse_gitlab_webhook,
};
use scarlett_runtime::github::classify::{Notification, classify};
use scarlett_runtime::github::identity::GithubAppIdentity;
use scarlett_runtime::github::js::js_number_string;
use scarlett_runtime::github::metadata::{Metadata, normalize};
use scarlett_runtime::github::request::{
    DeliveryHeaders, ParsedWebhook, acknowledged, is_supported_event, parse as parse_github_webhook,
};
use scarlett_runtime::github::sender::{CollaboratorPermissions, GithubContext};
use scarlett_runtime::gitlab::gitlab_rules::{event_name, route_source_keys, untrusted_arrival};
use scarlett_runtime::gitlab::webhook::SUPPORTED_GITLAB_WEBHOOK_EVENTS;
use scarlett_runtime::gitlab::webhook_classify::{classify_gitlab_webhook, gitlab_webhook_host};
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;

const WEBHOOK_BODY_LIMIT: usize = 10 * 1024 * 1024;
const PERMISSION_CHECK_TIMEOUT: Duration = Duration::from_secs(5);
const FACTORY_TRIAGE_COMMENT_MARKER: &str = "<!-- scarlett-factory-triage -->";
const LINKED_PROJECTS_SQL: &str = r#"SELECT DISTINCT p.org_id, p.id::text, i.provider_metadata->>'host'
    FROM source_control_installations i
    JOIN source_control_repositories r ON r.installation_id = i.id::text AND r.external_id = $3
    JOIN factory_project_repositories pr ON pr.repository_id = r.id::text
    JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id
      AND c.integration_id = i.integration_id AND c.installation_id = i.id::text
    JOIN projects p ON p.id::text = c.factory_project_id AND p.org_id = i.org_id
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
enum GithubIngress {
    Acknowledged(bool),
}

pub(super) async fn github(
    Extension(feed): Extension<Arc<Feed>>,
    Extension(projects): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if !projects.github_configured {
        return super::request_gate::not_found(&request);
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
    let headers = DeliveryHeaders {
        event: github_header(&parts.headers, "x-github-event", 64),
        delivery_id: github_header(&parts.headers, "x-github-delivery", 128),
        signature: github_header(&parts.headers, "x-hub-signature-256", 71),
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
        &feed,
        &parsed,
    )
    .await
    {
        Ok(GithubIngress::Acknowledged(ignored)) => {
            response(StatusCode::ACCEPTED, acknowledged(ignored), &parts.headers)
        }
        Err(error) => {
            tracing::error!("[Scarlett Factory] POST /web/github/webhook failed: {error}");
            github_routing_failed(&parts.headers)
        }
    }
}

/// The reply leaves this machine and is kept in GitHub's delivery log, so it
/// names no database detail. The cause is in the server log.
fn github_routing_failed(headers: &HeaderMap) -> Response {
    response(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "internal_error", "message": "GitHub webhook routing failed"}),
        headers,
    )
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
    feed: &Feed,
    parsed: &ParsedWebhook,
) -> Result<GithubIngress, OrderError> {
    let metadata = normalize(&parsed.event, &parsed.delivery_id, &parsed.payload);
    tracing::error!("[GitHub Webhook] {}", github_log(&metadata));
    if parsed.event == "push" {
        return Ok(GithubIngress::Acknowledged(true));
    }
    let (Some(installation_id), Some(repository_id)) =
        (metadata.installation_id, metadata.repository_id)
    else {
        return Ok(dispatch(pool, app, parsed).await?);
    };
    let installation_id = js_number_string(installation_id);
    let repository_id = js_number_string(repository_id);
    let linked =
        linked_projects(pool, "github", Some(&installation_id), &repository_id, None).await?;
    if linked.is_empty() {
        return Ok(dispatch(pool, app, parsed).await?);
    }
    if parsed.event == "issues"
        && parsed.payload.get("action").and_then(Value::as_str) == Some("opened")
    {
        return github_issues::opened(
            pool,
            app,
            feed,
            parsed,
            &installation_id,
            &repository_id,
            &linked,
        )
        .await;
    }
    if parsed.event == "pull_request"
        && parsed.payload.get("action").and_then(Value::as_str) == Some("labeled")
    {
        return Ok(GithubIngress::Acknowledged(true));
    }
    let Some(ingest) = linked_ingest(parsed, &installation_id, &repository_id) else {
        return Ok(dispatch(pool, app, parsed).await?);
    };
    let synchronized =
        github_pull_request::sync(pool, feed, &linked, parsed, &repository_id, &ingest).await?;
    let GithubIngress::Acknowledged(ignored) = dispatch(pool, app, parsed).await?;
    let recorded = if synchronized {
        true
    } else {
        record_linked(pool, &linked, &ingest).await?
    };
    Ok(GithubIngress::Acknowledged(if recorded {
        ignored
    } else {
        true
    }))
}

async fn dispatch(
    pool: &PgPool,
    app: Option<&GithubAppAuth>,
    parsed: &ParsedWebhook,
) -> Result<GithubIngress, sqlx::Error> {
    Ok(GithubIngress::Acknowledged(
        github_delivery::dispatch(pool, app, parsed).await?,
    ))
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

#[path = "../github/github-delivery.rs"]
mod github_delivery;
#[path = "../github/github-issue-intake.rs"]
mod github_issues;
pub(super) use github_issues::subscribed as github_issue_subscribed;
#[path = "../github/github-pull-request.rs"]
mod github_pull_request;

fn intake_selects(config: &Value, repository: &str, source: &str) -> Option<bool> {
    let Some(github) = config.get("github") else {
        return Some(false);
    };
    if !selection_enabled(github).ok()? {
        return Some(false);
    }
    let ids = selection_source_ids(github).ok()?;
    Some(ids.iter().any(|id| id.eq_ignore_ascii_case(repository) || *id == source))
}

async fn routes_elsewhere(
    conn: &mut PgConnection,
    linked: &[(String, String)],
    needles: &[String],
) -> Result<bool, sqlx::Error> {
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
    if routes_elsewhere(&mut tx, linked, &ingest.needles).await? {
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
        &[scarlett_core::board_engine::decision_route::ChainLink],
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
        let chain = serde_json::to_value(chain).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        let id = scarlett_runtime::adapters::work_plan_admission::insert(conn, scarlett_runtime::adapters::work_plan_admission::Decision {
            org, project, evaluation: &evaluation, work_item: item_id,
            identity: decision.get("idempotencyKey").and_then(Value::as_str).unwrap_or_default(),
            source: decision.get("sourceKey").and_then(Value::as_str), chain: &chain,
            actor: Some(actor), decision, status: "succeeded", now, completed: true,
        }).await?;
        return Ok(Some(id));
    }
    Ok(None)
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

struct Prefetched(Option<String>);

impl CollaboratorPermissions for Prefetched {
    fn collaborator_permission(&self, _: f64, _: &str, _: &str) -> Option<String> {
        self.0.clone()
    }
}

pub(super) async fn gitlab(
    Extension(feed): Extension<Arc<Feed>>,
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
        Ok(event) if event.event == "Pipeline Hook" => {
            match pipeline::apply(&projects.pool, &feed, &event).await {
                Ok(ignored) => response(StatusCode::ACCEPTED, json!({"ok":true,"ignored":ignored}), &parts.headers),
                Err(error) => {
                    tracing::error!(%error, "GitLab pipeline delivery failed");
                    response(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"internal_error"}), &parts.headers)
                }
            }
        }
        Ok(event) if SUPPORTED_GITLAB_WEBHOOK_EVENTS.contains(&event.event.as_str()) => {
            let metadata = normalize_gitlab_webhook_metadata(&json!({
                "event": &event.event,
                "payload": &event.payload,
            }));
            tracing::error!(
                "[GitLab Webhook] {metadata} deliveryId={}",
                event.delivery_id
            );
            match gitlab_ignored(&projects, &feed, &event, None).await {
                Ok(true) => response(
                    StatusCode::ACCEPTED,
                    json!({"ok":true,"ignored":true}),
                    &parts.headers,
                ),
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
    client: Option<&crate::units::gitlab::DirectGitLab>,
    event: &ParsedGitLabWebhook,
    host: &str,
    repository: &str,
    username: &str,
    decision: &mut Value,
) -> Value {
    let mut trusted = false;
    let mut factory_authored = false;
    if let Some(client) = client
        && let Some(iid) = event.payload["object_attributes"]["iid"].as_u64()
    {
        let kind = if decision["source"] == "gitlab-pr" {
            "merge_requests"
        } else {
            "issues"
        };
        let author =
            match scarlett_runtime::gitlab::gitlab_rules::embedded_author(&event.payload, username)
            {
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

struct IntakePlan<'a> {
    org: &'a str,
    project: &'a str,
    decision: Value,
    actor: Value,
    proposal: Option<(Value, &'static str)>,
    resolution: Resolution,
    evaluator: &'static str,
}

fn group_review(
    storage: &ProjectReads,
    org: &str,
    host: &str,
    event: &ParsedGitLabWebhook,
) -> bool {
    org == "local"
        && event.payload["project"]["path_with_namespace"]
            .as_str()
            .is_some_and(|slug| {
                crate::gitlab_group_review::covers(storage.review_group.as_deref(), host, slug)
            })
}

async fn gitlab_plan<'a>(
    pool: &PgPool,
    org: &'a str,
    project: &'a str,
    arrival: &Value,
    actor: Value,
) -> Result<Option<IntakePlan<'a>>, OrderError> {
    let mut decision = arrival.clone();
    if actor["trusted"] == true
        && decision["metadata"]["authorTrusted"] == true
        && let Some(created) = decision["metadata"]["sourceCreatedAt"]
            .as_str()
            .and_then(scarlett_runtime::js_date::parse_js_date)
    {
        let start: chrono::DateTime<Utc> = sqlx::query_scalar(
            "SELECT created_at FROM projects WHERE org_id=$1 AND id=$2::uuid",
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
    let merge_request = decision["source"] == "gitlab-pr";
    let proposal = if site.destination == site.initial && (site.cold || merge_request) {
        None
    } else if site.destination == "pr-review" && merge_request {
        let Some(start) = review_start(&mut *pool.acquire().await?, org, project).await? else {
            return Ok(None);
        };
        let status = start.status(&decision["metadata"]);
        Some((start.runner, status))
    } else {
        return Ok(None);
    };
    Ok(Some(IntakePlan {
        org,
        project,
        decision,
        actor,
        proposal,
        resolution: Resolution::Placed(site),
        evaluator: if ordered {
            "intake-order"
        } else {
            "route-list"
        },
    }))
}

struct ReviewStart {
    runner: Value,
    automatic: bool,
}

impl ReviewStart {
    /// Only a review of a trusted author's finished change starts without a
    /// person's consent.
    fn status(&self, metadata: &Value) -> &'static str {
        if self.automatic && metadata["authorTrusted"] == true && metadata["draft"] != true {
            "pending"
        } else {
            "proposed"
        }
    }
}

/// How the work board starts a merge request review; `None` when it has no
/// review phase with a runner Scarlett supports.
async fn review_start(
    conn: &mut PgConnection,
    org: &str,
    project: &str,
) -> sqlx::Result<Option<ReviewStart>> {
    let row: Option<(Value, bool)> = sqlx::query_as(
        "SELECT b.runner, b.auto_start FROM board_phases b
         WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.board_key='work'
           AND b.phase_key='pr-review' AND b.kind='working' AND b.runner IS NOT NULL",
    )
    .bind(org)
    .bind(project)
    .fetch_optional(conn)
    .await?;
    Ok(row
        .filter(|(runner, _)| super::work_item_transition_store::supported_runner(runner))
        .map(|(runner, automatic)| ReviewStart { runner, automatic }))
}

async fn gitlab_candidate_head(storage: &ProjectReads, feed: &Feed, event: &ParsedGitLabWebhook, polled_project: Option<&str>) -> Result<(), OrderError> {
    use super::run_api::board_requests::heads::Push;
    if event_name(event) != Some("mergeRequestUpdated") { return Ok(()); }
    let Some((host, repository, _)) = gitlab_repository(event) else { return Ok(()); };
    let Some(id) = event.payload["project"]["id"].as_i64().filter(|id| *id > 0) else { return Ok(()); };
    let mr = &event.payload["object_attributes"];
    let (Some(number), Some(branch), Some(before), Some(after)) = (mr["iid"].as_i64().filter(|id| *id > 0), mr["source_branch"].as_str(), mr["oldrev"].as_str(), mr["last_commit"]["id"].as_str()) else { return Ok(()); };
    if mr["state"] != "opened" || mr["source_project_id"] != id || mr["target_project_id"] != id { return Ok(()); }
    let push = Push { provider: "gitlab", repository: id, number, branch, host: &host, installation: None, before, after };
    for (org, project) in linked_projects(&storage.pool, "gitlab", None, &repository, Some(&host)).await? {
        if polled_project.is_some_and(|expected| org != "local" || project != expected) { continue; }
        push.apply(&storage.pool, feed, &org, &project).await?;
    }
    Ok(())
}

async fn gitlab_ignored(
    storage: &ProjectReads,
    feed: &Feed,
    event: &ParsedGitLabWebhook,
    polled_project: Option<&str>,
) -> Result<bool, OrderError> {
    gitlab_candidate_head(storage, feed, event, polled_project).await?;
    if gitlab_intake_requires_original(storage, feed, event, polled_project).await? {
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
    role: &'a str,
    decision: Value,
}

impl GitlabMessage<'_> {
    async fn send(
        self,
        mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
        storage: &ProjectReads,
        board: scarlett_runtime::boards::Board,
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
        let mut target =
            authoring::target(item, &mut tx, storage, org, project, branch, role).await?;
        // While paused, a live session is treated like an offline one: the
        // message is queued and the authoring lane delivers it after the pause.
        if matches!(target, Some(authoring::Target::Active(_)))
            && storage.dispatch_pause.refresh().await
        {
            target = Some(authoring::Target::Offline);
        }
        let response = match target {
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
                if changed.is_none() && decision["priority"] != "high" {
                    return Ok(true);
                }
                sqlx::query("UPDATE factory_deferred_decisions SET status='pending',attempts=0,completed_at=NULL
                    WHERE id=$1::uuid AND org_id=$2 AND factory_project_id=$3")
                    .bind(source_id).bind(org).bind(project).execute(&mut *tx).await?;
                None
            }
            Some(authoring::Target::Inactive) if decision["priority"] == "high" => None,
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
    if let Some(branch) = branch {
        for (org, project) in targets {
            let client = crate::units::gitlab::linked_client(storage, org, project, host, repository).await?;
            let (trusted, factory_authored) = match client {
                Some(client) => client.webhook_actor(host, repository, username).await,
                None => (false, false),
            };
            let mut tx = storage.pool.begin().await?;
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
                role: &role,
                decision,
            }
            .send(tx, storage, board, None)
            .await;
        }
    }
    let mut tx = storage.pool.begin().await?;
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
    polled_project: Option<&str>,
) -> Result<bool, OrderError> {
    let pool = &storage.pool;
    let Some((host, repository, username)) = gitlab_repository(event) else {
        return Ok(false);
    };
    let source = encode_canonical_source_id(&host, &repository);
    let projects = linked_projects(pool, "gitlab", None, &repository, Some(&host)).await?;
    let mut targets = Vec::new();
    for (org, project) in projects {
        if polled_project.is_some_and(|id| org != "local" || project != id) {
            continue;
        }
        super::intake_registry::registry_snapshot(pool, &org, &project).await?;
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
    targets.sort_unstable();
    targets.dedup();
    let identity = format!("gitlab:{repository}:{}", event.delivery_id);
    if let Some(name @ ("mergeRequestClosed" | "mergeRequestUpdated" | "mergeRequestMerged")) =
        event_name(event)
    {
        if name == "mergeRequestUpdated"
            && origin::updated(storage, feed, &targets, &host, &identity, event).await?
        {
            return Ok(false);
        }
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
    let Some(decision) = untrusted_arrival(event, &host, username, &identity) else {
        return Ok(true);
    };
    let mut plans = Vec::new();
    for (org, project) in &targets {
        let mut decision = decision.clone();
        let client = crate::units::gitlab::linked_client(storage, org, project, &host, &repository).await?;
        let actor = resolve_gitlab_actor(client.as_deref(), event, &host, &repository, username, &mut decision).await;
        let Ok(arrival) = super::intake_route_again_arrival::normalize(decision) else {
            return Ok(true);
        };
        let arrival = arrival.value();
        let Some(mut plan) =
            gitlab_plan(pool, org, project, arrival, actor).await?
        else {
            return Ok(true);
        };
        // Keep the intake card and manual proposal, but only the group worker starts reviews.
        if group_review(storage, org, &host, event)
            && let Some((_, status)) = &mut plan.proposal
        {
            *status = "proposed";
        }
        plans.push(plan);
    }
    apply_intake(pool, feed, &identity, &plans).await
}

async fn apply_intake(
    pool: &PgPool,
    feed: &Feed,
    identity: &str,
    plans: &[IntakePlan<'_>],
) -> Result<bool, OrderError> {
    let now = Utc::now().trunc_subsecs(3);
    let mut tx = pool.begin().await?;
    let mut changed = Vec::new();
    for plan in plans {
        let IntakePlan {
            org,
            project,
            decision: arrival,
            actor,
            proposal,
            resolution,
            evaluator,
        } = plan;
        let Some(key) = Source::linked(arrival) else {
            return Ok(true);
        };
        let Some(attempt) = arrival["idempotencyKey"].as_str() else {
            return Ok(true);
        };
        key.lock(&mut tx, org, project).await?;
        if record_evaluation(
            &mut tx,
            org,
            project,
            identity,
            Some((actor, arrival, &[])),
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
                .bind(org).bind(project).bind(identity).bind(key.key).fetch_one(&mut *tx).await?;
            if !replay {
                return Ok(true);
            }
            if key.ownership(&mut tx, org, project).await? != SourceOwnership::Linked {
                let queued: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT FROM factory_intake_decisions WHERE org_id=$1
                     AND factory_project_id=$2 AND idempotency_key=$3 AND source_key=$4 AND outcome='not_routed')",
                )
                .bind(org).bind(project).bind(attempt).bind(key.key).fetch_one(&mut *tx).await?;
                if !queued {
                    return Ok(true);
                }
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
        let site = match resolution {
            Resolution::Placed(site) => site,
            Resolution::NotRouted(reason) => {
                history(&mut tx, org, project, arrival, evaluator, Err(reason), now).await?;
                continue;
            }
        };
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
                proposal: proposal.as_ref().map(|(runner, status)| (runner, *status)),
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
        super::intake_route_again_worker::audit_movement(
            pool, org, project, arrival, site, filed,
        )
        .await;
        feed.touch(project);
    }
    Ok(false)
}

#[path = "../gitlab/gitlab-attached.rs"]
mod attached;
#[path = "../gitlab/gitlab-authoring.rs"]
pub(super) mod authoring;
#[path = "../gitlab/gitlab-delivery.rs"]
mod delivery;
#[path = "../gitlab/gitlab-origin.rs"]
mod origin;
#[path = "../gitlab/gitlab-pipeline-hook.rs"]
mod pipeline;
pub(crate) use delivery::run as run_notifications;
#[path = "../github/github-issue-import.rs"]
mod issue_import;
pub(in crate::units) use issue_import::import_github_issue;

#[path = "../github/github-backlog.rs"]
mod backlog;
pub(crate) use backlog::run as run_github_backlog;
#[path = "../gitlab/gitlab-backlog.rs"]
mod gitlab_backlog;
pub(crate) use gitlab_backlog::run as run_gitlab_backlog;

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
    scarlett_core::contracts::js_json::write_js_value(&fields, &mut line);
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

fn github_header<'a>(headers: &'a HeaderMap, name: &str, limit: usize) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let text = values.next()?.to_str().ok()?;
    (values.next().is_none() && text.len() <= limit).then_some(text)
}

fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn response(status: StatusCode, body: Value, headers: &HeaderMap) -> Response {
    native_json(status, body, headers)
}

#[cfg(test)]
#[path = "webhooks-retry-tests.rs"]
mod retry_tests;

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::owns_gitlab_branch;

    #[tokio::test]
    async fn github_routing_failure_reply_names_no_database_detail() {
        let reply = super::github_routing_failed(&axum::http::HeaderMap::new());
        assert_eq!(
            reply.status(),
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        );
        let body = axum::body::to_bytes(reply.into_body(), 1024).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"error": "internal_error", "message": "GitHub webhook routing failed"}),
        );
    }

    #[test]
    fn github_log_matches_installed_webhook_metadata() -> serde_json::Result<()> {
        for line in include_str!("../../../tests/fixtures/github-webhook-metadata.jsonl").lines() {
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
    fn gitlab_issue_ownership_excludes_foreign_branches() {
        let issue = scarlett_core::contracts::gitlab_reference::encode_issue_reference(&json!({
            "host": "gitlab.example", "projectId": "99", "issueIid": 7
        }))
        .unwrap();
        let key = format!("issue:{issue}");
        assert!(owns_gitlab_branch(Some(&key), "gitlab.example", "99"));
        assert!(owns_gitlab_branch(None, "gitlab.example", "99"));
        assert!(!owns_gitlab_branch(Some(&issue), "other.example", "99"));
        assert!(!owns_gitlab_branch(Some(&key), "gitlab.example", "100"));
    }

    const PROJECT: &str = "c4000000-0000-4000-8000-000000000001";
    const ITEM: &str = "c4000000-0000-4000-8000-000000000002";

    /// A live session on a card, whose merge request got a comment while dispatch was paused.
    struct HeldComment {
        _db: replay_db_rs::ReplayDb,
        _pause: tempfile::TempDir,
        pause_file: std::path::PathBuf,
        storage: super::ProjectReads,
        live_runs: std::sync::Arc<scarlett_runtime::live_sessions::live_runs::LiveRunRegistry>,
    }

    async fn held_comment() -> Result<HeldComment, Box<dyn std::error::Error>> {
        held_comment_on(std::sync::Arc::default()).await
    }

    async fn held_comment_on(
        live_runs: std::sync::Arc<scarlett_runtime::live_sessions::live_runs::LiveRunRegistry>,
    ) -> Result<HeldComment, Box<dyn std::error::Error>> {
        use super::{GitlabMessage, authoring};
        use scarlett_runtime::session_runtime::SessionSpec;

        const SESSION: &str = "c4000000-0000-4000-8000-000000000003";
        const IDENTITY: &str = "gitlab:octo/repo:delivery";
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let mut storage =
            crate::units::agent_controller::test_support::storage_at(
                &db.url(),
            );
        let pool = storage.pool.clone();
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        sqlx::query(
            "INSERT INTO projects (id, org_id, created_by, name, default_model_id, created_at, updated_at)
             VALUES ($1::uuid, 'local', 'local', 'Paused webhook', 'fixture-model', now(), now())",
        )
        .bind(PROJECT)
        .execute(&pool)
        .await?;
        crate::units::intake_registry::seed_new_project(&pool, "local", PROJECT).await?;
        let mut tx = pool.begin().await?;
        let (board, role) = authoring::work_board(&mut tx, "local", PROJECT)
            .await?
            .ok_or("seeded project has no work board")?;
        for sql in [
            format!(
                "INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
                 VALUES ('{ITEM}', 'local', '{PROJECT}', 'Paused work', now(), now())"
            ),
            format!(
                "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                     stage_history, sessions, created_by, created_at, updated_at)
                 VALUES ('{ITEM}', 'local', '{PROJECT}', '{ITEM}', 'work', '[\"execute\"]', '[]',
                     jsonb_build_object('{role}', jsonb_build_object('sessionId','{SESSION}','threadId','{SESSION}',
                         'startedBy','local','branch','work')), 'local', now(), now())"
            ),
            format!(
                "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role,
                     thread_id, resource_id, session_id, branch, status, created_at)
                 VALUES (gen_random_uuid(), 'local', '{PROJECT}', '{ITEM}', '{role}', '{SESSION}', '{PROJECT}',
                     '{SESSION}', 'work', 'active', now())"
            ),
            format!(
                "INSERT INTO source_control_sessions (id, session_id, project_repository_id, factory_project_id,
                     org_id, user_id, branch, base_branch, visibility, created_at, updated_at)
                 VALUES (gen_random_uuid(), '{SESSION}', 'repository', '{PROJECT}', 'local', 'local', 'work',
                     'main', 'org', now(), now())"
            ),
            format!(
                "INSERT INTO scarlett_threads (id, \"resourceId\", title, metadata, \"createdAt\", \"updatedAt\")
                 VALUES ('{SESSION}', '{PROJECT}', 'Paused', '{{\"factorySessionId\":\"{SESSION}\"}}', now(), now())"
            ),
        ] {
            sqlx::query(&sql).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        storage.sessions.create_session(SessionSpec {
            id: SESSION.to_owned(),
            owner_id: "local".to_owned(),
            resource_id: PROJECT.to_owned(),
            resource_explicit: true,
            org_id: Some("local".to_owned()),
            thread_id: None,
            project_id: None,
            initial_state: serde_json::from_value(json!({"factoryProjectId": PROJECT}))?,
        })?;
        let mut tx = pool.begin().await?;
        let target =
            authoring::target(ITEM, &mut tx, &storage, "local", PROJECT, "work", &role).await?;
        assert!(
            matches!(target, Some(authoring::Target::Active(_))),
            "the session must be able to answer, or this test proves nothing"
        );
        tx.rollback().await?;

        let pause_dir = tempfile::tempdir()?;
        let pause_file = pause_dir.path().join("pause");
        std::fs::write(&pause_file, b"")?;
        storage.dispatch_pause =
            scarlett_runtime::dispatcher::pause::DispatchPause::at(pause_file.clone());
        let message = GitlabMessage {
            org: "local",
            project: PROJECT,
            identity: IDENTITY,
            username: "alice",
            branch: "work",
            item: ITEM,
            revision: 1,
            role: &role,
            decision: json!({
                "type":"sendMessage", "role":role, "priority":"high", "message":"address the comment",
                "idempotencyKey":format!("{IDENTITY}:address-merge-request-comment")
            }),
        };
        let ignored = message
            .send(pool.begin().await?, &storage, board, None)
            .await?;
        assert!(!ignored);
        Ok(HeldComment {
            _db: db,
            _pause: pause_dir,
            pause_file,
            storage,
            live_runs,
        })
    }

    #[tokio::test]
    async fn paused_webhook_queues_the_message_instead_of_waking_the_session()
    -> Result<(), Box<dyn std::error::Error>> {
        let held = held_comment().await?;
        let pool = &held.storage.pool;
        let queued: (String, i32) =
            sqlx::query_as("SELECT status, attempts FROM factory_deferred_decisions")
                .fetch_one(pool)
                .await?;
        assert_eq!(queued, ("pending".to_owned(), 0));
        let messages: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_messages")
            .fetch_one(pool)
            .await?;
        assert_eq!(messages, 0, "the paused message reached the session");
        Ok(())
    }

    /// Ends the pause and runs the held comment as the authoring lane does.
    async fn resume(
        held: &HeldComment,
    ) -> Result<
        Result<(), scarlett_core::contracts::factory_dispatch_settle::AttemptError>,
        Box<dyn std::error::Error>,
    > {
        use scarlett_runtime::pg::factory_dispatch_leases::{LeaseClaim, claim_gitlab_authoring};

        if held.pause_file.exists() {
            std::fs::remove_file(&held.pause_file)?;
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        let claim = LeaseClaim {
            owner_id: "authoring",
            now_ms,
            lease_expires_at_ms: now_ms + 60_000,
            limit: 1,
        };
        let row = claim_gitlab_authoring(&held.storage.pool, claim, Some("local"))
            .await?
            .pop()
            .ok_or("the held comment was not claimable")?;
        Ok(super::authoring::retry(&held.live_runs, &held.storage, &row).await)
    }

    /// A follow-up whose card's thread holds a running or parked turn is not
    /// delivered: it stays queued, then the next pass delivers it exactly once.
    #[tokio::test]
    async fn a_follow_up_waits_while_a_turn_blocks_the_thread()
    -> Result<(), Box<dyn std::error::Error>> {
        use scarlett_core::contracts::factory_dispatch_settle::AttemptError;

        let registry = std::sync::Arc::new(
            scarlett_runtime::live_sessions::live_runs::LiveRunRegistry::default(),
        );
        let held = held_comment_on(std::sync::Arc::clone(&registry))
            .await
            .map_err(|e| format!("fixture: {e}"))?;
        let attempts: i32 = sqlx::query_scalar("SELECT attempts FROM factory_deferred_decisions")
            .fetch_one(&held.storage.pool)
            .await
            .map_err(|e| format!("attempts: {e}"))?;
        assert_eq!(attempts, 0, "the pause already released its claim");
        let reservation = registry.begin_run("c4000000-0000-4000-8000-000000000003", "run-1", true);
        let outcome = resume(&held).await.map_err(|e| format!("resume: {e}"))?;
        assert!(
            matches!(
                &outcome,
                Err(AttemptError::Postponed {
                    available_at_ms: None
                })
            ),
            "a blocked thread must postpone without an attempt: {outcome:?}"
        );
        drop(reservation);
        // Release the claim so the next pass can take it; when that pass runs is
        // the settle step's own contract.
        sqlx::query(
            "UPDATE factory_deferred_decisions SET status='pending', attempts=0,
                 lease_owner=NULL, lease_expires_at=NULL",
        )
        .execute(&held.storage.pool)
        .await?;
        assert_eq!(resume(&held).await?, Ok(()));
        let delivered: Vec<(String,)> =
            sqlx::query_as("SELECT status FROM scarlett_notifications WHERE kind = 'rule-message'")
                .fetch_all(&held.storage.pool)
                .await?;
        assert_eq!(delivered, [("delivered".to_owned(),)]);
        Ok(())
    }

    #[tokio::test]
    async fn a_held_comment_is_delivered_although_the_card_changed_meanwhile()
    -> Result<(), Box<dyn std::error::Error>> {
        let held = held_comment().await?;
        // What a push to the merge request does to its card.
        sqlx::query("UPDATE factory_board_items SET revision = revision + 1")
            .execute(&held.storage.pool)
            .await?;
        assert_eq!(resume(&held).await?, Ok(()));
        let delivered: Vec<(String, String)> = sqlx::query_as(
            "SELECT status, summary FROM scarlett_notifications WHERE kind = 'rule-message'",
        )
        .fetch_all(&held.storage.pool)
        .await?;
        assert_eq!(
            delivered,
            [("delivered".to_owned(), "address the comment".to_owned())]
        );
        Ok(())
    }

    /// The card was canceled during the pause, so no session may take the comment. It must fail
    /// where a person sees it, and the person can send it again once the work has restarted.
    #[tokio::test]
    async fn a_held_comment_without_a_run_fails_visibly_and_can_be_retried()
    -> Result<(), Box<dyn std::error::Error>> {
        use scarlett_core::contracts::factory_dispatch_settle::AttemptError;

        let held = held_comment().await?;
        let pool = &held.storage.pool;
        sqlx::raw_sql(
            "UPDATE factory_run_bindings SET status = 'revoked', revoked_at = now();
             UPDATE factory_board_items SET revision = revision + 1",
        )
        .execute(pool)
        .await?;
        let logged = crate::logging::capture::Capture::default();
        let outcome = {
            let (subscriber, _) = crate::logging::subscriber(None, logged.clone());
            let _logging = tracing::subscriber::set_default(subscriber);
            resume(&held).await?
        };
        let Err(AttemptError::Failed {
            rule_rejected_settled: true,
            message,
            ..
        }) = &outcome
        else {
            return Err(format!("the comment was dropped: {outcome:?}").into());
        };
        assert!(message.contains("comment"), "{message}");
        assert!(logged.text().contains("comment"), "{}", logged.text());

        let id: String = sqlx::query_scalar(
            "UPDATE factory_deferred_decisions SET status = 'failed',
                 failure_code = 'session_unavailable', lease_owner = NULL, lease_expires_at = NULL
             RETURNING id::text",
        )
        .fetch_one(pool)
        .await?;
        let retried = crate::units::decision_retry::retry(
            &mut *pool.acquire().await?,
            "local",
            "local",
            PROJECT,
            &id,
            false,
        )
        .await?;
        assert!(retried.is_ok(), "a person cannot retry the comment");
        let status: String = sqlx::query_scalar("SELECT status FROM factory_deferred_decisions")
            .fetch_one(pool)
            .await?;
        assert_eq!(status, "retry");
        Ok(())
    }
}
