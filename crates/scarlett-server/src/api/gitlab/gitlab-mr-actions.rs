use axum::body::to_bytes;
use axum::extract::{Extension, Request};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::Response;
use serde::Deserialize;
use rig_reqwest::reqwest;

#[path = "gitlab-action-recovery.rs"]
mod recovery;
use recovery::{send_write, reconcile};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::mr_read::{linked_target, safe_positive_integer, supported_connection};
use super::result::{StatusResponse, fetch_failure};
use super::{DirectGitLab, ProjectReads, bounded_body, error, local_project_id, path_segment, respond};
use crate::units::{
    contract::ApiError,
    run_api::board_requests,
    request_auth::resolve_request_auth,
    source_control_session_create::is_valid_git_ref,
};

const MAX_BODY: usize = 72 * 1024;
const PAGE_SIZE: usize = 100;
const MAX_PAGE: u32 = 100;

#[derive(Clone, Copy)]
enum Action {
    Create,
    Update(u64),
    Merge(u64),
    Discussion(u64),
    Pipeline(u64),
    Jobs(u64),
}

#[derive(Clone)]
struct Operation {
    method: Method,
    iid: Option<u64>,
    resource: Option<&'static str>,
    query: Option<u32>,
    payload: Option<Value>,
    binding: Option<uuid::Uuid>,
}

pub(crate) async fn ensure_schema(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::raw_sql(include_str!("../../../../../migrations/0580-gitlab-pipeline-state.sql"))
    .execute(pool)
    .await?;
    Ok(())
}

pub(in crate::units) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let head = request.method() == Method::HEAD;
    let response = match execute(&storage, request).await {
        Ok(result) | Err(result) => respond(result, &headers),
    };
    if head { super::head_without_body(response) } else { response }
}

async fn execute(storage: &ProjectReads, request: Request) -> Result<StatusResponse, StatusResponse> {
    let auth = resolve_request_auth(&request)
        .map_err(|_| error(StatusCode::UNAUTHORIZED, "unauthorized"))?;
    if auth.org_id != super::LOCAL {
        return Err(error(StatusCode::FORBIDDEN, "gitlab_local_connection_required"));
    }
    let (link, action) = route(request.uri().path()).ok_or_else(invalid_request)?;
    let project = local_project_id(&request)
        .and_then(|raw| uuid::Uuid::parse_str(&raw).ok())
        .ok_or_else(invalid_request)?;
    if !super::project_allowed(&request, project) {
        return Err(error(StatusCode::FORBIDDEN, "gitlab_project_scope_mismatch"));
    }
    let project = project.to_string();
    let Some(target) = linked_target(&storage.pool, &project, &link).await
        .map_err(database_failure)?
    else {
        return Err(error(StatusCode::NOT_FOUND, "project_repository_not_found"));
    };
    let client = storage.gitlab_for(&auth.org_id, &project, &target.connection_id).await
        .map_err(database_failure)?.ok_or_else(|| error(StatusCode::SERVICE_UNAVAILABLE, "gitlab_not_configured"))?;
    target.check_hosts(&client).map_err(fetch_failure)?;
    if !supported_connection(&target) {
        return Err(fetch_failure("GitLab installation connection metadata is invalid."));
    }
    let external = safe_positive_integer(&target.external_id).ok_or_else(invalid_request)?;
    if matches!(*request.method(), Method::GET | Method::HEAD) {
        let page = page_number(&request).ok_or_else(invalid_request)?;
        let operation = action.list(page).ok_or_else(invalid_request)?;
        let mut result = call_provider(&client, external, &operation, None).await.map_err(ProviderError::response)?;
        if matches!(action, Action::Pipeline(_)) {
            annotate_pipelines(&storage.pool, &auth.org_id, &project, &client, external, &mut result.body).await?;
        }
        return Ok(result);
    }
    let key = request_key(request.headers()).ok_or_else(|| {
        error(StatusCode::BAD_REQUEST, "gitlab_idempotency_key_required")
    })?;
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, MAX_BODY).await
        .map_err(|_| error(StatusCode::PAYLOAD_TOO_LARGE, "gitlab_action_body_too_large"))?;
    let operation = action.write(&parts.method, &bytes).ok_or_else(invalid_request)?;
    let scope = json!([auth.org_id, auth.user_id, project, link, client.endpoint_host(), external]);
    WriteReceipt { storage, client: &client, project: external, scope, key, tenant: (&auth.org_id, &project) }.execute(&operation).await
}

async fn annotate_pipelines(pool: &PgPool, org: &str, project: &str, client: &DirectGitLab, external: u64, body: &mut Value) -> Result<(), StatusResponse> {
    let Some(items) = body["items"].as_array_mut() else { return Ok(()) };
    let ids: Vec<i64> = items.iter().filter_map(|item| item["id"].as_i64()).collect();
    if ids.is_empty() { return Ok(()) }
    let repository = i64::try_from(external).map_err(|_| invalid_request())?;
    let updates = sqlx::query_as::<_, (i64, String, String, Option<chrono::DateTime<chrono::Utc>>)>(
        "SELECT pipeline_id,status,head,revision_at FROM scarlett_gitlab_pipeline_states
         WHERE org_id=$1 AND project_id=$2 AND host=$3 AND repository_id=$4 AND pipeline_id=ANY($5)",
    ).bind(org).bind(project).bind(client.endpoint_host()).bind(repository).bind(&ids)
      .fetch_all(pool).await.map_err(database_failure)?;
    for item in items {
        if let Some((_, status, head, revision)) = updates.iter().find(|(id, _, head, _)| item["id"].as_i64() == Some(*id) && item["sha"].as_str() == Some(head.as_str())) {
            item["lastWebhookUpdate"] = json!({"status":status,"sha":head,"updatedAt":revision});
        }
    }
    Ok(())
}

fn route(path: &str) -> Option<(String, Action)> {
    let mut parts = path.strip_prefix("/web/gitlab/projects/")?.split('/');
    let link = uuid::Uuid::parse_str(&path_segment(parts.next()?)).ok()?.to_string();
    let action = match parts.next()? {
        "pr" => Action::Create,
        "pipelines" => {
            let pipeline = safe_positive_integer(&path_segment(parts.next()?))?;
            if parts.next()? != "jobs" { return None; }
            Action::Jobs(pipeline)
        }
        "prs" => {
            let iid = safe_positive_integer(&path_segment(parts.next()?))?;
            match parts.next() {
                None => Action::Update(iid),
                Some("merge") => Action::Merge(iid),
                Some("discussions") => Action::Discussion(iid),
                Some("pipelines") => Action::Pipeline(iid),
                _ => return None,
            }
        }
        _ => return None,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((link, action))
}

fn invalid_request() -> StatusResponse {
    error(StatusCode::BAD_REQUEST, "invalid_gitlab_action")
}

fn database_failure(cause: sqlx::Error) -> StatusResponse {
    tracing::error!(%cause, "GitLab action store failed");
    error(StatusCode::INTERNAL_SERVER_ERROR, "gitlab_action_store_failed")
}

fn request_key(headers: &HeaderMap) -> Option<uuid::Uuid> {
    let mut values = headers.get_all("idempotency-key").iter();
    let raw = values.next()?.to_str().ok()?;
    if values.next().is_some() || raw.len() != 36 {
        return None;
    }
    uuid::Uuid::parse_str(raw).ok().filter(|key| !key.is_nil())
}

fn page_number(request: &Request) -> Option<u32> {
    let query = request.uri().query().unwrap_or_default();
    let mut pages = form_urlencoded::parse(query.as_bytes()).filter(|(key, _)| key == "page");
    let page = match pages.next() {
        Some((_, value)) => value.parse().ok()?,
        None => 1,
    };
    (pages.next().is_none() && (1..=MAX_PAGE).contains(&page)).then_some(page)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MergeRequestInput {
    branch: Option<String>,
    binding_id: Option<uuid::Uuid>,
    base: Option<String>,
    title: Option<String>,
    body: Option<String>,
    state_event: Option<StateEvent>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum StateEvent { Close, Reopen }

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MergeInput {
    sha: String,
    squash: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscussionInput {
    body: String,
}

impl Action {
    fn list(self, page: u32) -> Option<Operation> {
        let (iid, resource) = match self {
            Self::Discussion(iid) => (iid, "discussions"),
            Self::Pipeline(iid) => (iid, "pipelines"),
            Self::Jobs(pipeline) => (pipeline, "jobs"),
            _ => return None,
        };
        Some(Operation { method: Method::GET, iid: Some(iid), resource: Some(resource), query: Some(page), payload: None, binding: None })
    }

    fn write(self, method: &Method, bytes: &[u8]) -> Option<Operation> {
        let mut binding = None;
        let (method, iid, resource, payload) = match (method, self) {
            (&Method::POST, Self::Create) => {
                let input: MergeRequestInput = serde_json::from_slice(bytes).ok()?;
                binding = input.binding_id;
                (Method::POST, None, None, Some(mr_payload(input, true)?))
            }
            (&Method::PATCH, Self::Update(iid)) => {
                let input = serde_json::from_slice(bytes).ok()?;
                (Method::PUT, Some(iid), None, Some(mr_payload(input, false)?))
            }
            (&Method::POST, Self::Merge(iid)) => (Method::PUT, Some(iid), Some("merge"), Some(merge_payload(bytes)?)),
            (&Method::POST, Self::Discussion(iid)) => {
                let input: DiscussionInput = serde_json::from_slice(bytes).ok()?;
                if !valid_text(&input.body, 65_536, true) {
                    return None;
                }
                (Method::POST, Some(iid), Some("discussions"), Some(json!({"body": input.body})))
            }
            (&Method::POST, Self::Pipeline(iid)) if bytes.is_empty() => (Method::POST, Some(iid), Some("pipelines"), None),
            _ => return None,
        };
        Some(Operation { method, iid, resource, query: None, payload, binding })
    }
}

fn mr_payload(input: MergeRequestInput, create: bool) -> Option<Value> {
    if create {
        if input.branch.is_none() || input.base.is_none() || input.title.is_none() || input.state_event.is_some() {
            return None;
        }
    } else if input.branch.is_some() || input.binding_id.is_some() {
        return None;
    }
    if input.branch.as_deref().is_some_and(|branch| !is_valid_git_ref(branch))
        || input.base.as_deref().is_some_and(|base| !is_valid_git_ref(base))
        || input.title.as_deref().is_some_and(|title| !valid_text(title, 256, true))
        || input.body.as_deref().is_some_and(|body| !valid_text(body, 65_536, false))
        || input.branch.as_ref().is_some_and(|branch| input.base.as_ref() == Some(branch))
    {
        return None;
    }
    let mut payload = serde_json::Map::new();
    for (key, value) in [("source_branch", input.branch), ("target_branch", input.base), ("title", input.title), ("description", input.body)] {
        if let Some(value) = value {
            payload.insert(key.to_owned(), Value::String(value));
        }
    }
    if let Some(event) = input.state_event {
        payload.insert("state_event".to_owned(), serde_json::to_value(event).ok()?);
    }
    (!payload.is_empty()).then_some(Value::Object(payload))
}

fn merge_payload(bytes: &[u8]) -> Option<Value> {
    let input: MergeInput = serde_json::from_slice(bytes).ok()?;
    if !valid_head(&input.sha) {
        return None;
    }
    Some(match input.squash {
        Some(squash) => json!({"sha": input.sha, "squash": squash}),
        None => json!({"sha": input.sha}),
    })
}

fn valid_text(value: &str, limit: usize, nonblank: bool) -> bool {
    value.len() <= limit && !value.contains('\0') && (!nonblank || !value.trim().is_empty())
}

struct WriteReceipt<'a> {
    storage: &'a ProjectReads,
    client: &'a DirectGitLab,
    project: u64,
    scope: Value,
    key: uuid::Uuid,
    tenant: (&'a str, &'a str),
}

impl WriteReceipt<'_> {
async fn execute(&self, operation: &Operation) -> Result<StatusResponse, StatusResponse> {
    let Self { storage, client, project, scope, key, tenant: (org, factory_project) } = self;
    let (pool, project, key) = (&storage.pool, *project, *key);
    let fingerprint = fingerprint(operation)?;
    let binding = operation.binding.map(|id| id.to_string());
    let branch = operation.payload.as_ref().and_then(|payload| payload["source_branch"].as_str());
    let bound = match binding.as_deref() {
        Some(binding) => Some((binding, branch.ok_or_else(invalid_request)?)),
        None => None,
    };
    let mut claim = pool.begin().await.map_err(database_failure)?;
    let inserted = sqlx::query("INSERT INTO scarlett_gitlab_action_receipts (scope,request_key,fingerprint)
        VALUES ($1,$2,$3) ON CONFLICT DO NOTHING")
        .bind(scope).bind(key).bind(&fingerprint).execute(&mut *claim).await.map_err(database_failure)?;
    if inserted.rows_affected() == 0 {
        claim.rollback().await.map_err(database_failure)?;
        return match replay(pool, scope, key, &fingerprint).await? {
            Some(result) => Ok(result),
            None => {
                let result = reconcile(client, project, operation, key).await
                    .ok_or_else(|| error(StatusCode::CONFLICT, "gitlab_action_outcome_unknown"))?;
                self.finalize(result, bound).await
            }
        };
    }
    if let Some((binding, branch)) = bound {
        board_requests::preflight(&mut claim, org, factory_project, binding, project, branch)
            .await.map_err(binding_failure)?;
    }
    claim.commit().await.map_err(database_failure)?;
    match send_write(client, project, operation, key).await {
        Ok(result) => self.finalize(result, bound).await,
        Err(cause) => {
            if cause.safe_to_repeat() {
                sqlx::query("DELETE FROM scarlett_gitlab_action_receipts WHERE scope=$1 AND request_key=$2")
                    .bind(scope).bind(key).execute(pool).await.map_err(database_failure)?;
            }
            Err(cause.response())
        }
    }
}

async fn finalize(&self, result: StatusResponse, bound: Option<(&str, &str)>) -> Result<StatusResponse, StatusResponse> {
    let mut tx = self.storage.pool.begin().await.map_err(database_failure)?;
    let updated = sqlx::query("UPDATE scarlett_gitlab_action_receipts SET outcome=$3
        WHERE scope=$1 AND request_key=$2 AND outcome IS NULL")
        .bind(&self.scope).bind(self.key).bind(json!([result.status.as_u16(), &result.body]))
        .execute(&mut *tx).await.map_err(database_failure)?;
    if updated.rows_affected() == 1 && let Some((binding, branch)) = bound {
        associate_candidate(&self.storage.github_endpoint, &mut tx, self.tenant, binding, self.project, branch, &result.body).await?;
    }
    tx.commit().await.map_err(database_failure)?;
    Ok(result)
}
}

async fn associate_candidate(
    github: &crate::github_endpoint::GithubEndpoint,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    (org, project): (&str, &str),
    binding: &str,
    repository: u64,
    branch: &str,
    body: &Value,
) -> Result<(), StatusResponse> {
    let invalid = || ProviderError::Unconfirmed.response();
    if body["source_branch"].as_str() != Some(branch)
        || body["source_project_id"].as_u64() != Some(repository)
        || body["target_project_id"].as_u64() != Some(repository)
    {
        return Err(invalid());
    }
    let iid = body["iid"].as_u64().ok_or_else(invalid)?;
    let url = body["web_url"].as_str().ok_or_else(invalid)?;
    let head = body["sha"].as_str().filter(|sha| valid_head(sha)).ok_or_else(invalid)?;
    board_requests::associate(github, tx, org, project, binding, "gitlab", repository, iid, url, branch, head, None)
        .await.map_err(binding_failure)
}

fn binding_failure(cause: ApiError) -> StatusResponse {
    StatusResponse {
        status: cause.status(),
        body: json!({"error":"gitlab_board_binding_failed","message":cause.to_string()}),
    }
}

fn valid_head(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64) && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn fingerprint(operation: &Operation) -> Result<String, StatusResponse> {
    let data = serde_json::to_vec(&(
        operation.method.as_str(), operation.iid, operation.resource, &operation.payload, operation.binding,
    )).map_err(|_| invalid_request())?;
    Ok(blake3::hash(&data).to_hex().to_string())
}

async fn replay(pool: &PgPool, scope: &Value, key: uuid::Uuid, fingerprint: &str) -> Result<Option<StatusResponse>, StatusResponse> {
    let row = sqlx::query_as::<_, (String, Option<Value>)>(
        "SELECT fingerprint,outcome FROM scarlett_gitlab_action_receipts WHERE scope=$1 AND request_key=$2",
    ).bind(scope).bind(key).fetch_optional(pool).await.map_err(database_failure)?;
    let Some((stored, outcome)) = row else {
        return Err(error(StatusCode::CONFLICT, "gitlab_action_retry"));
    };
    if stored != fingerprint {
        return Err(error(StatusCode::CONFLICT, "gitlab_idempotency_key_reused"));
    }
    let Some(outcome) = outcome else {
        return Ok(None);
    };
    let Some(status) = outcome[0].as_u64().and_then(|status| u16::try_from(status).ok())
        .and_then(|status| StatusCode::from_u16(status).ok())
    else {
        return Err(error(StatusCode::INTERNAL_SERVER_ERROR, "gitlab_invalid_action_receipt"));
    };
    let mut outcome = outcome;
    Ok(Some(StatusResponse { status, body: outcome[1].take() }))
}

#[derive(Debug, thiserror::Error)]
enum ProviderError {
    #[error("GitLab request is unavailable: {0}")]
    Unsent(&'static str),
    #[error("GitLab request outcome is unknown")]
    Unconfirmed,
    #[error("GitLab rejected the request ({0})")]
    Rejected(StatusCode),
}

impl ProviderError {
    fn safe_to_repeat(&self) -> bool {
        matches!(self, Self::Unsent(_)) || matches!(self, Self::Rejected(status) if status.is_client_error() && *status != StatusCode::REQUEST_TIMEOUT)
    }

    fn response(self) -> StatusResponse {
        match self {
            Self::Rejected(status) if status.is_client_error() => {
                error(status, "gitlab_action_rejected")
            }
            Self::Unsent("GitLab host is cooling down") => {
                error(StatusCode::TOO_MANY_REQUESTS, "gitlab_rate_limited")
            }
            Self::Unsent(message) => fetch_failure(message),
            other => fetch_failure(other.to_string()),
        }
    }
}

impl DirectGitLab {
    pub(in crate::units) async fn merge_at_head(&self, project: u64, iid: u64, sha: &str, key: uuid::Uuid) -> Result<Value, StatusCode> {
        if project == 0 || iid == 0 || key.is_nil() || !valid_head(sha) {
            return Err(StatusCode::BAD_REQUEST);
        }
        let operation = Operation { method: Method::PUT, iid: Some(iid), resource: Some("merge"), query: None, payload: Some(json!({"sha": sha})), binding: None };
        call_provider(self, project, &operation, Some(key)).await.map(|result| result.body).map_err(|cause| match cause {
            ProviderError::Rejected(status) => status,
            ProviderError::Unsent("GitLab host is cooling down") => StatusCode::TOO_MANY_REQUESTS,
            ProviderError::Unsent(_) | ProviderError::Unconfirmed => StatusCode::BAD_GATEWAY,
        })
    }
}

async fn call_provider(client: &DirectGitLab, project: u64, operation: &Operation, key: Option<uuid::Uuid>) -> Result<StatusResponse, ProviderError> {
    let mut url = client.projects_url.clone();
    {
        let mut path = url.path_segments_mut().map_err(|()| ProviderError::Unsent("GitLab API URL is invalid"))?;
        path.push(&project.to_string()).push(if operation.resource == Some("jobs") {
            "pipelines"
        } else {
            "merge_requests"
        });
        if let Some(iid) = operation.iid { path.push(&iid.to_string()); }
        if let Some(resource) = operation.resource { path.push(resource); }
    }
    if let Some(page) = operation.query {
        url.query_pairs_mut().append_pair("page", &page.to_string()).append_pair("per_page", "100");
    }
    send_provider(client, operation, key, url).await
}

async fn send_provider(client: &DirectGitLab, operation: &Operation, key: Option<uuid::Uuid>, url: reqwest::Url) -> Result<StatusResponse, ProviderError> {
    let created = operation.method == Method::POST;
    let mut request = client.client.request(operation.method.clone(), url).header(header::ACCEPT, "application/json");
    request = client.authenticate(request);
    if let Some(key) = key {
        request = request.header("idempotency-key", key.to_string());
    }
    if let Some(payload) = &operation.payload {
        request = request.json(payload);
    }
    let mut permit = crate::gitlab_pacing::acquire(client.endpoint_host()).await.map_err(ProviderError::Unsent)?;
    let mut response = request.send().await.map_err(|cause| {
        if cause.is_connect() {
            ProviderError::Unsent("GitLab connection failed")
        } else {
            ProviderError::Unconfirmed
        }
    })?;
    let status = response.status();
    permit.observe(status.as_u16(), response.headers().get(header::RETRY_AFTER).and_then(|value| value.to_str().ok()));
    if !status.is_success() {
        return Err(ProviderError::Rejected(status));
    }
    let declared_next = match (operation.query, response.headers().get("x-next-page")) {
        (_, None) | (None, _) => None,
        (Some(_), Some(value)) if value.is_empty() => Some(None),
        (Some(page), Some(value)) => {
            let next = value.to_str().ok().and_then(|value| value.parse::<u32>().ok());
            if next != Some(page + 1) { return Err(ProviderError::Unconfirmed); }
            Some(next)
        }
    };
    let bytes = bounded_body(&mut response).await.map_err(|_| ProviderError::Unconfirmed)?;
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| ProviderError::Unconfirmed)?;
    if let Some(page) = operation.query {
        let rows = body.as_array().filter(|rows| rows.len() <= PAGE_SIZE).ok_or(ProviderError::Unconfirmed)?;
        let next = declared_next.unwrap_or_else(|| (rows.len() == PAGE_SIZE).then_some(page + 1));
        if next.is_some_and(|next| next > MAX_PAGE) {
            return Err(ProviderError::Unsent("GitLab listing exceeded its pagination limit"));
        }
        return Ok(StatusResponse { status: StatusCode::OK, body: json!({"items": body, "nextPage": next}) });
    }
    if operation.method != Method::GET && !valid_write_response(operation, &body) {
        return Err(ProviderError::Unconfirmed);
    }
    Ok(StatusResponse { status: if created { StatusCode::CREATED } else { StatusCode::OK }, body })
}

fn valid_write_response(operation: &Operation, body: &Value) -> bool {
    match operation.resource {
        Some("merge") => {
            body["state"] == "merged"
                && operation.payload.as_ref().is_some_and(|payload| {
                    body["sha"].as_str().zip(payload["sha"].as_str())
                        .is_some_and(|(actual, expected)| actual.eq_ignore_ascii_case(expected))
                })
        }
        Some("discussions") => body["id"].as_str().is_some_and(|id| !id.is_empty()),
        Some("pipelines") => body["id"].as_u64().is_some_and(|id| id > 0),
        None => body["iid"].as_u64().is_some_and(|iid| {
            iid > 0 && operation.iid.is_none_or(|expected| iid == expected)
        }),
        Some(_) => false,
    }
}
