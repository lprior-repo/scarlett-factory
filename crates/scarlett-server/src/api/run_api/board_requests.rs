use axum::{Extension, Json, Router, extract::{DefaultBodyLimit, Path}, http::StatusCode, response::{IntoResponse, Response}, routing::get};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::units::{ProjectReads, contract::{ApiError, ApiPrincipal, ProjectScope, RequestId}};

mod provider;
#[cfg(test)]
mod tests;

pub(crate) fn router<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new()
        .route("/api/v1/runs/{id}/board_change_request", get(read_run).post(merge))
        .route("/api/v1/board_items/{id}/change_request", get(read_card))
        .layer(DefaultBodyLimit::max(8192))
}

const SELECT: &str = "SELECT a.binding_id, a.provider, a.repository_id, a.number, a.request_url,
    a.merged_sha, a.issue_updated, a.merge_head, a.source_id, src.external_id, r.branch, b.metadata
    FROM factory_board_run_change_requests a JOIN factory_run_bindings r ON r.id=a.binding_id
    JOIN factory_board_items b ON b.org_id=a.org_id AND b.factory_project_id=a.project_id AND b.id::text=r.work_item_id
    JOIN factory_work_item_sources src ON src.id=a.source_id AND src.org_id=a.org_id
       AND src.factory_project_id=a.project_id AND src.work_item_id=b.work_item_id
    WHERE a.org_id=$1 AND a.project_id=$2";

const REPOSITORY: &str = "SELECT i.external_id, i.provider_metadata->>'host', r.slug
    FROM factory_project_source_control_connections c
    JOIN factory_project_repositories pr ON pr.connection_id=c.id::text
    JOIN source_control_repositories r ON r.id::text=pr.repository_id
    JOIN source_control_installations i ON i.id::text=r.installation_id AND i.org_id=$1 AND i.integration_id=$3
    JOIN source_control_installations ci ON ci.id::text=c.installation_id AND ci.org_id=$1 AND ci.integration_id=$3
    WHERE c.factory_project_id=$2 AND c.integration_id=$3 AND r.external_id=$4
    AND ($3='github' OR i.provider_metadata->>'host'=ci.provider_metadata->>'host')
    ORDER BY pr.id LIMIT 2";

#[derive(Clone, Copy)]
struct Candidate<'a> {
    provider: &'a str,
    repository: i64,
    number: i64,
    url: &'a str,
}

pub(in crate::units) async fn preflight(
    tx: &mut Transaction<'_, Postgres>, org: &str, project: &str, binding: &str,
    repository: u64, branch: &str,
) -> Result<(), ApiError> {
    use scarlett_core::contracts::gitlab_reference::{decode_issue_reference, normalize_gitlab_host};
    let id = Uuid::parse_str(binding).map_err(|_| invalid("Invalid board run binding"))?;
    let repositories = sqlx::query_as::<_, (String, Option<String>, String)>(REPOSITORY)
        .bind(org).bind(project).bind("gitlab").bind(positive(repository)?.to_string())
        .fetch_all(&mut **tx).await.map_err(storage_error)?;
    let [(_, Some(host), _)] = repositories.as_slice() else { return Err(not_found()); };
    let sources = sqlx::query_scalar::<_, String>("SELECT src.external_id FROM factory_run_bindings r
        JOIN factory_board_items b ON b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id
        AND b.id::text=r.work_item_id JOIN factory_work_item_sources src ON src.org_id=b.org_id
        AND src.factory_project_id=b.factory_project_id AND src.work_item_id=b.work_item_id
        WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.id=$3 AND r.branch=$4 AND r.status='active'
        AND r.stop_requested_at IS NULL AND src.integration_id='gitlab' AND src.role='origin' AND src.source_type='issue'
        AND NOT EXISTS (SELECT 1 FROM factory_board_run_change_requests WHERE binding_id=r.id AND merge_head IS NOT NULL)
        ORDER BY src.id LIMIT 2 FOR UPDATE OF r,b,src")
        .bind(org).bind(project).bind(id).bind(branch).fetch_all(&mut **tx).await.map_err(storage_error)?;
    let [source] = sources.as_slice() else { return Err(not_found()); };
    let reference = decode_issue_reference(source.strip_prefix("issue:").unwrap_or(source)).ok_or_else(not_found)?;
    if reference.source.project_id != repository.to_string()
        || reference.source.host.as_deref().map(normalize_gitlab_host) != Some(normalize_gitlab_host(host)) {
        return Err(not_found());
    }
    Ok(())
}

pub(in crate::units) async fn associate(
    tx: &mut Transaction<'_, Postgres>, org: &str, project: &str, binding: &str,
    provider: &str, repository: u64, number: u64, url: &str, branch: &str, head: &str,
) -> Result<(), ApiError> {
    let id = Uuid::parse_str(binding).map_err(|_| invalid("Invalid board run binding"))?;
    let candidate = Candidate { provider, repository: positive(repository)?, number: positive(number)?, url };
    if !matches!(provider, "github" | "gitlab") { return Err(invalid("Invalid candidate identity")); }
    let sources = sqlx::query_as::<_, (Uuid, String, String)>("SELECT src.id, src.external_id, r.branch
        FROM factory_run_bindings r JOIN factory_board_items b ON b.org_id=r.org_id
        AND b.factory_project_id=r.factory_project_id AND b.id::text=r.work_item_id
        JOIN factory_work_item_sources src ON src.org_id=b.org_id AND src.factory_project_id=b.factory_project_id
        AND src.work_item_id=b.work_item_id AND src.role='origin' AND src.source_type='issue' AND src.integration_id=$4
        WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.id=$3 AND r.status='active' AND r.stop_requested_at IS NULL
        ORDER BY src.id LIMIT 2")
        .bind(org).bind(project).bind(id).bind(provider).fetch_all(&mut **tx).await.map_err(storage_error)?;
    let [(source_id, external, binding_branch)] = sources.as_slice() else {
        return if sources.is_empty() && provider == "github" { Ok(()) } else { Err(not_found()) };
    };
    if !valid_sha(head) { return Err(invalid("Invalid candidate identity")); }
    if binding_branch != branch { return Err(conflict("Candidate branch does not match the board run")); }
    target(tx, org, project, candidate, external).await?;
    save_association(tx, org, project, id, *source_id, candidate, head).await
}

async fn save_association(
    tx: &mut Transaction<'_, Postgres>, org: &str, project: &str, binding: Uuid,
    source: Uuid, candidate: Candidate<'_>, head: &str,
) -> Result<(), ApiError> {
    let stored = sqlx::query("INSERT INTO factory_board_run_change_requests AS old
        (binding_id, org_id, project_id, source_id, provider, repository_id, number, request_url)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
        ON CONFLICT (binding_id) DO UPDATE SET number=excluded.number, request_url=excluded.request_url
        WHERE old.org_id=excluded.org_id AND old.project_id=excluded.project_id AND old.source_id=excluded.source_id
        AND old.provider=excluded.provider AND old.repository_id=excluded.repository_id AND old.merge_head IS NULL")
        .bind(binding).bind(org).bind(project).bind(source).bind(candidate.provider).bind(candidate.repository)
        .bind(candidate.number).bind(candidate.url).execute(&mut **tx).await.map_err(storage_error)?;
    if stored.rows_affected() != 1 { return Err(conflict("A merge has already been requested for this board run")); }
    if candidate.provider == "gitlab" {
        sqlx::query("UPDATE factory_board_items b SET metadata=COALESCE(metadata,'{}') || $4,
            revision=revision+1, changed_at=GREATEST(clock_timestamp(),changed_at+interval '1 millisecond'), updated_at=now()
            FROM factory_run_bindings r WHERE r.id=$1 AND b.id::text=r.work_item_id
            AND b.org_id=$2 AND b.factory_project_id=$3")
            .bind(binding).bind(org).bind(project)
            .bind(json!({"openPullRequestNumber":candidate.number,"pullRequestHeadSha":head,
                "reviewVerdict":null,"reviewedHeadSha":null,"reviewedPullRequestNumber":null}))
            .execute(&mut **tx).await.map_err(storage_error)?;
        crate::units::feed_events::bump_board_version(&mut **tx, org, project).await.map_err(storage_error)?;
    }
    Ok(())
}

#[derive(Debug, FromRow)]
struct BoardRequest {
    binding_id: Uuid, provider: String, repository_id: i64, number: i64, request_url: String,
    merged_sha: Option<String>, issue_updated: bool, merge_head: Option<String>, source_id: Uuid,
    external_id: String, branch: String, metadata: Value,
}

impl BoardRequest {
    fn candidate(&self) -> Candidate<'_> {
        Candidate { provider: &self.provider, repository: self.repository_id, number: self.number, url: &self.request_url }
    }
    fn approved(&self) -> Option<&str> {
        let sha = self.metadata["reviewedHeadSha"].as_str().filter(|sha| valid_sha(sha))?;
        (self.metadata["reviewVerdict"] == "approve" && self.metadata["reviewedPullRequestNumber"] == self.number
            && self.metadata["openPullRequestNumber"] == self.number && self.metadata["pullRequestHeadSha"] == sha).then_some(sha)
    }
    fn response(&self) -> BoardResponse<'_> {
        BoardResponse { binding_id: self.binding_id, provider: &self.provider, number: self.number, request_url: &self.request_url,
            head_sha: self.merge_head.as_deref().or_else(|| self.metadata["pullRequestHeadSha"].as_str()),
            eligible: !self.issue_updated && (self.merge_head.is_some() || self.approved().is_some()),
            merged_sha: self.merged_sha.as_deref(), issue_updated: self.issue_updated }
    }
}

#[derive(Serialize)]
struct BoardResponse<'a> {
    binding_id: Uuid, provider: &'a str, number: i64, request_url: &'a str,
    head_sha: Option<&'a str>, eligible: bool, merged_sha: Option<&'a str>, issue_updated: bool,
}

async fn load(db: &mut PgConnection, scope: &ProjectScope, id: Uuid, clause: &str) -> Result<BoardRequest, ApiError> {
    sqlx::query_as(&format!("{SELECT} {clause}"))
        .bind(scope.org_id()).bind(scope.project_id().to_string()).bind(id)
        .fetch_optional(db).await.map_err(storage_error)?.ok_or_else(not_found)
}

async fn read_card(
    Extension(storage): Extension<ProjectReads>, Extension(scope): Extension<ProjectScope>,
    Extension(request): Extension<RequestId>, Path(id): Path<Uuid>,
) -> Response {
    respond(request, async {
        let mut db = storage.pool.acquire().await.map_err(storage_error)?;
        let row = load(&mut db, &scope, id, "AND b.id=$3 ORDER BY (b.metadata->>'openPullRequestNumber'=a.number::text) DESC NULLS LAST,r.created_at DESC,r.id LIMIT 1").await?;
        Ok(Json(row.response()).into_response())
    }.await)
}

async fn read_run(
    Extension(storage): Extension<ProjectReads>, Extension(scope): Extension<ProjectScope>,
    Extension(request): Extension<RequestId>, Path(id): Path<Uuid>,
) -> Response {
    respond(request, async {
        let mut db = storage.pool.acquire().await.map_err(storage_error)?;
        let row = load(&mut db, &scope, id, "AND a.binding_id=$3").await?;
        Ok(Json(row.response()).into_response())
    }.await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Merge { expected_head_sha: String }

async fn merge(
    Extension(storage): Extension<ProjectReads>, Extension(scope): Extension<ProjectScope>,
    Extension(principal): Extension<ApiPrincipal>, Extension(request): Extension<RequestId>,
    Path(id): Path<Uuid>, Json(body): Json<Merge>,
) -> Response {
    respond(request, async {
        principal.require_user()?;
        if !valid_sha(&body.expected_head_sha) { return Err(invalid("Expected a full lowercase commit SHA")); }
        let sha = &body.expected_head_sha;
        let mut row = merge_once(&storage, &scope, id, sha).await?;
        if !row.issue_updated {
            row = update_issue(&storage, &scope, id).await?;
        }
        Ok(Json(row.response()).into_response())
    }.await)
}

async fn merge_once(storage: &ProjectReads, scope: &ProjectScope, id: Uuid, sha: &str) -> Result<BoardRequest, ApiError> {
    let mut tx = storage.pool.begin().await.map_err(storage_error)?;
    let mut row = load(&mut tx, scope, id, "AND a.binding_id=$3 FOR UPDATE OF a,b").await?;
    if let Some(recorded) = row.merge_head.as_deref() {
        if recorded != sha { return Err(conflict("A different head was submitted for merge")); }
    } else {
        if row.approved() != Some(sha) { return Err(conflict("The current candidate head needs approval")); }
        sqlx::query("UPDATE factory_board_run_change_requests SET merge_head=$2 WHERE binding_id=$1")
            .bind(id).bind(sha).execute(&mut *tx).await.map_err(storage_error)?;
        tx.commit().await.map_err(storage_error)?;
        tx = storage.pool.begin().await.map_err(storage_error)?;
        row = load(&mut tx, scope, id, "AND a.binding_id=$3 FOR UPDATE OF a,b").await?;
    }
    if row.merged_sha.is_none() {
        let target = target(&mut tx, scope.org_id(), &scope.project_id().to_string(), row.candidate(), &row.external_id).await?;
        let provider = provider::Connection::open(storage, scope.org_id(), &target).await?;
        if !provider.merged(&row, sha).await? {
            if row.approved() != Some(sha) { return Err(conflict("The current candidate head needs approval")); }
            provider.ready(&row, sha).await?;
            provider.merge(&row, sha).await?;
        }
        sqlx::query("UPDATE factory_board_run_change_requests SET merged_sha=$2 WHERE binding_id=$1")
            .bind(id).bind(sha).execute(&mut *tx).await.map_err(storage_error)?;
        row.merged_sha = Some(sha.to_owned());
    }
    tx.commit().await.map_err(storage_error)?;
    Ok(row)
}

async fn update_issue(storage: &ProjectReads, scope: &ProjectScope, id: Uuid) -> Result<BoardRequest, ApiError> {
    let mut tx = storage.pool.begin().await.map_err(storage_error)?;
    let mut row = load(&mut tx, scope, id, "AND a.binding_id=$3 FOR UPDATE OF a").await?;
    if !row.issue_updated && row.merged_sha.is_some() {
        let target = target(&mut tx, scope.org_id(), &scope.project_id().to_string(), row.candidate(), &row.external_id).await?;
        provider::Connection::open(storage, scope.org_id(), &target).await?.close_issue(&row, target.issue).await?;
        sqlx::query("UPDATE factory_work_item_sources SET state='closed',revision=revision+1,updated_at=now(),synced_at=now() WHERE id=$1 AND state IS DISTINCT FROM 'closed'")
            .bind(row.source_id).execute(&mut *tx).await.map_err(storage_error)?;
        sqlx::query("UPDATE factory_board_run_change_requests SET issue_updated=true WHERE binding_id=$1")
            .bind(id).execute(&mut *tx).await.map_err(storage_error)?;
        crate::units::feed_events::bump_board_version(&mut *tx, scope.org_id(), &scope.project_id().to_string()).await.map_err(storage_error)?;
        row.issue_updated = true;
    }
    tx.commit().await.map_err(storage_error)?;
    Ok(row)
}

struct Target { installation: Option<u64>, host: Option<String>, issue: u64 }

async fn target(db: &mut PgConnection, org: &str, project: &str, candidate: Candidate<'_>, source: &str) -> Result<Target, ApiError> {
    let repositories = sqlx::query_as::<_, (String, Option<String>, String)>(REPOSITORY)
        .bind(org).bind(project).bind(candidate.provider).bind(candidate.repository.to_string())
        .fetch_all(db).await.map_err(storage_error)?;
    let [(installation, host, slug)] = repositories.as_slice() else { return Err(not_found()); };
    let repository = candidate.repository.to_string();
    let number = candidate.number;
    let source = source.strip_prefix("issue:").unwrap_or(source);
    let (installation, host, issue) = if candidate.provider == "github" {
        let key = format!("github:{repository}:issue:");
        let issue = source.strip_prefix(&key).and_then(|value| value.parse::<u64>().ok());
        if candidate.url != format!("https://github.com/{slug}/pull/{number}") { return Err(not_found()); }
        let installation = installation.parse::<u64>().ok().filter(|n| (1..=9_007_199_254_740_991).contains(n)).ok_or_else(not_found)?;
        (Some(installation), None, issue)
    } else {
        use scarlett_core::contracts::gitlab_reference::{decode_issue_reference, normalize_gitlab_host};
        let host = host.as_deref().map(normalize_gitlab_host).ok_or_else(not_found)?;
        let reference = decode_issue_reference(source).ok_or_else(not_found)?;
        let url = url::Url::parse(candidate.url).map_err(|_| not_found())?;
        if reference.source.project_id != repository || reference.source.host.as_deref().map(normalize_gitlab_host) != Some(host.clone())
            || &url[url::Position::BeforeHost..url::Position::AfterPort] != host || url.path() != format!("/{slug}/-/merge_requests/{number}")
            || !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
            return Err(not_found());
        }
        (None, Some(host), Some(reference.issue_iid))
    };
    let issue = issue.filter(|number| *number > 0).ok_or_else(not_found)?;
    Ok(Target { installation, host, issue })
}

fn respond(request: RequestId, result: Result<Response, ApiError>) -> Response {
    result.unwrap_or_else(|error| error.encode_run_api(Some(request)))
}
fn valid_sha(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64) && sha.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
fn positive(number: u64) -> Result<i64, ApiError> {
    i64::try_from(number).ok().filter(|number| *number > 0).ok_or_else(|| invalid("Invalid candidate number"))
}
fn invalid(message: &str) -> ApiError { ApiError::bad_request(message) }
fn conflict(message: &str) -> ApiError { ApiError::new(StatusCode::CONFLICT, message) }
fn not_found() -> ApiError { ApiError::not_found("Board change request not found") }
fn storage_error(_: sqlx::Error) -> ApiError { ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Board change request storage failed") }
