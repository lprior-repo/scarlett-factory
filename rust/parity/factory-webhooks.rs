//! Native GitHub and GitLab webhook verification and event acknowledgment.

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Extension, Request, State};
use axum::http::{HeaderMap, StatusCode, request::Parts};
use axum::response::Response;
use chrono::{SubsecRound as _, Utc};
use serde_json::{Map, Value, json};
use std::time::Duration;

use super::factory_intake_config::get_config;
use super::factory_intake_init::{ensure_intake_ready, selection_enabled, selection_source_ids};
use super::factory_metrics_storage::SplitWindow;
use super::github_collaborator::GithubAppAuth;
use super::{Original, ProjectReads, native_json, original};
use factory_github::classify::{Notification, classify};
use factory_github::identity::GithubAppIdentity;
use factory_github::js::js_number_string;
use factory_github::metadata::normalize;
use factory_github::request::{
    DeliveryHeaders, ParsedWebhook, acknowledged, is_supported_event, parse as parse_github_webhook,
};
use factory_github::sender::{
    AUTHOR_GATED_KINDS, CollaboratorPermissions, GithubContext, is_authorized_sender, is_bot_sender,
};
use mastra_contracts::gitlab_webhook_metadata::normalize_gitlab_webhook_metadata;
use mastra_contracts::gitlab_webhook_request::{
    GitLabWebhookHeaders, GitLabWebhookRequestError, ParsedGitLabWebhook, parse_gitlab_webhook,
};
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};

const WEBHOOK_BODY_LIMIT: usize = 10 * 1024 * 1024;
/// The whole collaborator lookup (App token, then permission) gets this long; a slow lookup
/// counts as unauthorized, as the original's race against its timer does.
const PERMISSION_CHECK_TIMEOUT: Duration = Duration::from_secs(5);
const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";
/// Triage-marked comments are the factory's own routing output; the original ignores them.
const FACTORY_TRIAGE_COMMENT_MARKER: &str = "<!-- mastra-factory-triage -->";
const LINKED_PROJECTS_SQL: &str = r#"SELECT DISTINCT p.org_id, p.id::text
    FROM source_control_installations i
    JOIN source_control_repositories r ON r.installation_id = i.id::text AND r.external_id = $3
    JOIN factory_project_repositories pr ON pr.repository_id = r.id::text
    JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id
      AND c.integration_id = i.integration_id AND c.installation_id = i.id::text
    JOIN factory_projects p ON p.id::text = c.factory_project_id AND p.org_id = i.org_id
    WHERE i.integration_id = $1 AND i.external_id = $2"#;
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
    VALUES (gen_random_uuid(), $1, $2)";
const PULL_REQUEST_SUBSCRIPTIONS_SQL: &str = r#"SELECT session_id, resource_id, thread_id
    FROM integration_subscriptions
    WHERE integration_id = 'github' AND target_key = $1 AND ($2 OR status = 'open')
    ORDER BY created_at ASC"#;
const THREAD_EXISTS_SQL: &str = "SELECT EXISTS (SELECT 1 FROM mastra_threads WHERE id = $1)";

enum GithubIngress {
    Acknowledged(bool),
    Proxy,
}

pub(super) async fn github(
    State(original): State<Original>,
    Extension(projects): Extension<ProjectReads>,
    request: Request,
) -> Response {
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
    let metadata =
        normalize_github_webhook_metadata(&parsed.event, &parsed.delivery_id, &parsed.payload);
    eprintln!("[GitHub Webhook] {metadata}");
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
        // The original's ingest reads throw here; the factory's route error handler answers with
        // the raw database message.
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

/// Settles the deliveries that need no side effects natively. Pushes stay with the original,
/// which owns their orchestration. A delivery for a project-linked repository is recorded
/// natively only when no board, provenance subscription, or work item can route it; subscriptions
/// bound to a live thread stay with the original, which owns those effects. Author-gated kinds
/// are settled here by the sender gate.
async fn github_ingress(
    pool: &PgPool,
    app: Option<&GithubAppAuth>,
    window: &SplitWindow,
    parsed: &ParsedWebhook,
) -> Result<GithubIngress, sqlx::Error> {
    if parsed.event == "push" {
        return Ok(GithubIngress::Proxy);
    }
    let metadata = normalize(&parsed.event, &parsed.delivery_id, &parsed.payload);
    let (Some(installation_id), Some(repository_id)) =
        (metadata.installation_id, metadata.repository_id)
    else {
        return dispatch(pool, app, parsed).await;
    };
    let installation_id = js_number_string(installation_id);
    let repository_id = js_number_string(repository_id);
    let linked: Vec<(String, String)> = sqlx::query_as(LINKED_PROJECTS_SQL)
        .bind("github")
        .bind(&installation_id)
        .bind(&repository_id)
        .fetch_all(pool)
        .await?;
    if linked.is_empty() {
        return dispatch(pool, app, parsed).await;
    }
    if parsed.event == "issues"
        && parsed.payload.get("action").and_then(Value::as_str) == Some("opened")
    {
        return issue_opened(pool, window, parsed, &repository_id, &linked).await;
    }
    // The factory's linked ingest records no row for label changes, so the webhook is acknowledged plainly.
    if parsed.event == "pull_request"
        && parsed.payload.get("action").and_then(Value::as_str) == Some("labeled")
    {
        return Ok(GithubIngress::Acknowledged(false));
    }
    let Some(ingest) = linked_ingest(parsed, &installation_id, &repository_id) else {
        return Ok(GithubIngress::Proxy);
    };
    // The original's linked-project ingest resolves the sender's collaborator permission
    // (untimed) before the author gate runs, and the gate then reads that cached answer.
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

/// The sender and subscription gates. A subscription bound to a live thread is the original's
/// dispatch, so it proxies.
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
        // The original catches a failed per-subscription delivery and counts it, so a failed
        // thread check is left to the original.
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

/// The ingress identity, provenance target, and mention needles of a delivery the original's
/// ingest records. `None` when the delivery is not one of the ingested kinds, or when its body
/// could carry a factory mention or triage marker that the original routes.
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

/// The original's `issueOpened` ingest for a project-linked repository, which returns before the
/// sender gate. A new issue in a repository Work Intake does not select is ignored with no write.
/// A selected repository, a pending split, or a work item already referencing the issue proxies.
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

/// `githubIssueIntakeSelected` over the stored Work Intake config: the GitHub selection is enabled
/// and lists `repository` case-insensitively. `None` for a stored shape the original would coerce
/// or throw on, so the delivery proxies.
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

/// Whether the window is mid-migration, or a board or work item in a linked project could route
/// the delivery to the original.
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

/// Whether a work item in a linked project already references one of `needles`. The original
/// resolves such an item before its intake-selection gate, so it can route the delivery.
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

/// Writes the ingress and evaluation rows the original's ingest commits for a linked delivery.
/// Any board, provenance subscription, split migration, or work item that could route the
/// delivery returns `false` before a write, so the original settles it.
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
    let result = json!({
        "status": "accepted",
        "itemId": null,
        "revision": null,
        "code": null,
        "reason": null,
        "decisions": []
    });
    for (org, project) in linked {
        let ingress_id: Option<String> = sqlx::query_scalar(RULE_INGRESS_SQL)
            .bind(org)
            .bind(project)
            .bind(&ingest.identity)
            .bind(Json(&result))
            .bind(now)
            .fetch_optional(&mut *tx)
            .await?;
        if let Some(ingress_id) = ingress_id {
            sqlx::query(RULE_EVALUATION_SQL)
                .bind(ingress_id)
                .bind(now)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    Ok(true)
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

/// Whether the author gate lets `notification` through. Factory's own App and bots on the
/// authorized list pass without a lookup; a human sender gets one collaborator lookup, and
/// any lookup failure leaves them unauthorized.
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
    // The original answers a bot from the allowlist alone, with no collaborator lookup.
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

/// A collaborator permission resolved ahead of the synchronous sender gate.
struct Prefetched(Option<String>);

impl CollaboratorPermissions for Prefetched {
    fn collaborator_permission(&self, _: f64, _: &str, _: &str) -> Option<String> {
        self.0.clone()
    }
}

pub(super) async fn gitlab(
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
        Ok(event) if gitlab_event_supported(&event) => {
            let metadata = normalize_gitlab_webhook_metadata(&json!({
                "event": &event.event,
                "payload": &event.payload,
            }));
            eprintln!(
                "[GitLab Webhook] {metadata} deliveryId={}",
                event.delivery_id
            );
            if gitlab_event_reaches_ingress(&event) {
                route_to_ingress(original, parts, body).await
            } else {
                response(StatusCode::ACCEPTED, json!({"ok":true}), &parts.headers)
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

fn gitlab_event_supported(event: &ParsedGitLabWebhook) -> bool {
    ["Issue Hook", "Note Hook", "Merge Request Hook", "Push Hook"].contains(&event.event.as_str())
}

/// Whether Node's ingest or dispatch can act on this event. Push Hook and Note
/// hooks on a noteable other than an Issue or MergeRequest are verified no-ops in
/// `rules.js` (`eventName` returns undefined) and `webhook-dispatch.js`, so Node
/// answers `{ok:true}` with no side effects and the native side need not proxy.
fn gitlab_event_reaches_ingress(event: &ParsedGitLabWebhook) -> bool {
    let attributes = event
        .payload
        .get("object_attributes")
        .and_then(Value::as_object);
    match event.event.as_str() {
        "Issue Hook" | "Merge Request Hook" => true,
        "Note Hook" => attributes
            .and_then(|value| value.get("noteable_type"))
            .and_then(Value::as_str)
            .is_some_and(|noteable| noteable == "Issue" || noteable == "MergeRequest"),
        _ => false,
    }
}
fn normalize_github_webhook_metadata(
    event: &str,
    delivery: &str,
    payload: &Map<String, Value>,
) -> Value {
    let repository = payload.get("repository").and_then(Value::as_object);
    let issue = payload.get("issue").and_then(Value::as_object);
    let pull_request = payload.get("pull_request").and_then(Value::as_object);
    let sender = payload.get("sender").and_then(Value::as_object);
    let installation = payload.get("installation").and_then(Value::as_object);
    let issue_pull_request = issue
        .and_then(|value| value.get("pull_request"))
        .and_then(Value::as_object);
    let pull_request_number = pull_request
        .and_then(|value| value.get("number"))
        .filter(|value| finite_number(value))
        .cloned()
        .or_else(|| {
            (event == "issue_comment" && issue_pull_request.is_some())
                .then(|| {
                    issue
                        .and_then(|value| value.get("number"))
                        .filter(|value| finite_number(value))
                        .cloned()
                })
                .flatten()
        });
    let mut metadata = Map::new();
    metadata.insert("event".to_owned(), Value::String(event.to_owned()));
    metadata.insert("deliveryId".to_owned(), Value::String(delivery.to_owned()));
    insert_metadata(
        &mut metadata,
        "action",
        payload.get("action").and_then(nonempty_string),
    );
    insert_metadata(
        &mut metadata,
        "repository",
        repository
            .and_then(|value| value.get("full_name"))
            .and_then(nonempty_string),
    );
    insert_metadata(
        &mut metadata,
        "repositoryId",
        repository
            .and_then(|value| value.get("id"))
            .filter(|value| finite_number(value))
            .cloned(),
    );
    insert_metadata(
        &mut metadata,
        "issueNumber",
        issue
            .and_then(|value| value.get("number"))
            .filter(|value| finite_number(value))
            .cloned(),
    );
    insert_metadata(&mut metadata, "pullRequestNumber", pull_request_number);
    insert_metadata(
        &mut metadata,
        "sender",
        sender
            .and_then(|value| value.get("login"))
            .and_then(nonempty_string),
    );
    insert_metadata(
        &mut metadata,
        "senderType",
        sender
            .and_then(|value| value.get("type"))
            .and_then(nonempty_string),
    );
    insert_metadata(
        &mut metadata,
        "installationId",
        installation
            .and_then(|value| value.get("id"))
            .filter(|value| finite_number(value))
            .cloned(),
    );
    Value::Object(metadata)
}

fn insert_metadata<T>(metadata: &mut Map<String, Value>, key: &str, value: Option<T>)
where
    T: Into<Value>,
{
    if let Some(value) = value {
        metadata.insert(key.to_owned(), value.into());
    }
}

fn nonempty_string(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn finite_number(value: &Value) -> bool {
    value
        .as_number()
        .and_then(|number| number.as_f64())
        .is_some_and(f64::is_finite)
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
    use serde_json::{Value, json};

    use crate::original::Original;

    use super::proxy_or_unavailable;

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
