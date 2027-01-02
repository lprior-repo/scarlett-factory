use axum::{Extension, Json, Router, extract::{DefaultBodyLimit, Path}, http::StatusCode, response::{IntoResponse, Response}, routing::get};
use scarlett_runtime::pg::source_control_target::SourceControlTarget;
use serde::{Deserialize, Serialize};
use sqlx::types::Json as DbJson;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::units::{ProjectReads, contract::{ApiError, ApiPrincipal, ProjectScope, RequestId}};

mod provider;
mod publication;
pub(in crate::units) mod heads;
#[cfg(test)]
mod tests;

pub(crate) fn router<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new()
        .route("/api/v1/runs/{id}/board_change_request", get(read_run).post(merge))
        .route("/api/v1/board_items/{id}/change_request", get(read_card))
        .layer(DefaultBodyLimit::max(8192))
}

const SELECT: &str = "SELECT a.binding_id, a.provider, a.repository_id, a.number, a.request_url,
    a.merged_sha, a.issue_updated, a.merge_head, a.source_id, src.external_id, COALESCE(a.published_branch, r.branch) AS branch, b.metadata,
    a.approved_target, a.delivery_error, b.id AS card_id, b.board, b.stages, b.stage_history, b.revision,
    engineering_paused(b.org_id,b.factory_project_id,b.id) AS premise_paused
    FROM factory_board_run_change_requests a JOIN factory_run_bindings r ON r.id=a.binding_id
    JOIN factory_board_items b ON b.org_id=a.org_id AND b.factory_project_id=a.project_id AND b.id::text=r.work_item_id
    JOIN factory_work_item_sources src ON src.id=a.source_id AND src.org_id=a.org_id
       AND src.factory_project_id=a.project_id AND src.work_item_id=public.factory_variant_origin(b.org_id,b.factory_project_id,b.id,b.work_item_id)
    WHERE a.org_id=$1 AND a.project_id=$2";

const REPOSITORY: &str = "SELECT i.external_id, i.provider_metadata->>'host', r.slug, c.id, i.id, r.id
    FROM factory_project_source_control_connections c
    JOIN factory_project_repositories pr ON pr.connection_id=c.id::text
    JOIN source_control_repositories r ON r.id::text=pr.repository_id
    JOIN source_control_installations i ON i.id::text=r.installation_id AND i.org_id=$1 AND i.integration_id=$3
    WHERE c.factory_project_id=$2 AND c.integration_id=$3 AND r.external_id=$4
    AND c.installation_id=i.id::text
    ORDER BY pr.id LIMIT 2 FOR SHARE OF c,pr,r,i";

type RepositoryConnection = (String, Option<String>, String, Uuid, Uuid, Uuid);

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
    let repositories = sqlx::query_as::<_, RepositoryConnection>(REPOSITORY)
        .bind(org).bind(project).bind("gitlab").bind(positive(repository)?.to_string())
        .fetch_all(&mut **tx).await.map_err(storage_error)?;
    let [(_, Some(host), ..)] = repositories.as_slice() else { return Err(not_found()); };
    let sources = sqlx::query_scalar::<_, String>("SELECT src.external_id FROM factory_run_bindings r
        JOIN factory_board_items b ON b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id
        AND b.id::text=r.work_item_id JOIN factory_work_item_sources src ON src.org_id=b.org_id
        AND src.factory_project_id=b.factory_project_id AND src.work_item_id=public.factory_variant_origin(b.org_id,b.factory_project_id,b.id,b.work_item_id)
        WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.id=$3 AND r.branch=$4 AND r.status='active'
        AND r.stop_requested_at IS NULL AND src.integration_id='gitlab' AND src.role='origin' AND src.source_type='issue'
        AND NOT EXISTS (SELECT 1 FROM factory_board_run_change_requests WHERE binding_id=r.id AND merge_head IS NOT NULL)
        ORDER BY src.id LIMIT 2 FOR UPDATE OF r,b,src")
        .bind(org).bind(project).bind(id).bind(branch).fetch_all(&mut **tx).await.map_err(storage_error)?;
    let [source] = sources.as_slice() else { return Err(not_found()); };
    require_current_findings(tx, org, project, id).await?;
    let reference = decode_issue_reference(source.strip_prefix("issue:").unwrap_or(source)).ok_or_else(not_found)?;
    if reference.source.project_id != repository.to_string()
        || reference.source.host.as_deref().map(normalize_gitlab_host) != Some(normalize_gitlab_host(host)) {
        return Err(not_found());
    }
    Ok(())
}

async fn require_current_findings(tx: &mut Transaction<'_, Postgres>, org: &str, project: &str, binding: Uuid) -> Result<(), ApiError> {
    let card: Option<Uuid> = sqlx::query_scalar("SELECT b.id FROM factory_board_items b JOIN factory_run_bindings r
        ON r.org_id=b.org_id AND r.factory_project_id=b.factory_project_id AND b.id::text=r.work_item_id
        WHERE b.org_id=$1 AND b.factory_project_id=$2 AND r.id=$3 FOR SHARE OF b")
        .bind(org).bind(project).bind(binding).fetch_optional(&mut **tx).await.map_err(storage_error)?;
    if let Some(card) = card {
        let paused: bool = sqlx::query_scalar("SELECT engineering_paused($1,$2,$3)")
            .bind(org).bind(project).bind(card).fetch_one(&mut **tx).await.map_err(storage_error)?;
        if paused { return Err(conflict("A required finding is no longer current")); }
    }
    Ok(())
}

pub(in crate::units) async fn associate(
    github: &crate::github_endpoint::GithubEndpoint,
    tx: &mut Transaction<'_, Postgres>, org: &str, project: &str, binding: &str,
    provider: &str, repository: u64, number: u64, url: &str, branch: &str, head: &str,
    publication_run: Option<&str>,
) -> Result<(), ApiError> {
    let id = Uuid::parse_str(binding).map_err(|_| invalid("Invalid board run binding"))?;
    let candidate = Candidate { provider, repository: positive(repository)?, number: positive(number)?, url };
    if !matches!(provider, "github" | "gitlab") { return Err(invalid("Invalid candidate identity")); }
    let sources = sqlx::query_as::<_, (Uuid, String, String)>("SELECT src.id, src.external_id, r.branch
        FROM factory_run_bindings r JOIN factory_board_items b ON b.org_id=r.org_id
        AND b.factory_project_id=r.factory_project_id AND b.id::text=r.work_item_id
        JOIN factory_work_item_sources src ON src.org_id=b.org_id AND src.factory_project_id=b.factory_project_id
        AND src.work_item_id=public.factory_variant_origin(b.org_id,b.factory_project_id,b.id,b.work_item_id) AND src.role='origin' AND src.source_type='issue' AND src.integration_id=$4
        WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.id=$3 AND r.status='active' AND r.stop_requested_at IS NULL
        ORDER BY src.id LIMIT 2")
        .bind(org).bind(project).bind(id).bind(provider).fetch_all(&mut **tx).await.map_err(storage_error)?;
    let [(source_id, external, binding_branch)] = sources.as_slice() else {
        return if sources.is_empty() && provider == "github" { Ok(()) } else { Err(not_found()) };
    };
    if !valid_sha(head) { return Err(invalid("Invalid candidate identity")); }
    require_current_findings(tx, org, project, id).await?;
    let target = target(github, tx, org, project, candidate, external).await?;
    match (provider, publication_run) {
        ("github", Some(run)) => publication::verify(github, tx, id, (org, project), run, &target.pin.repository, branch, head).await?,
        ("gitlab", None) if binding_branch == branch => {},
        _ => return Err(conflict("Candidate does not match the board run publication")),
    }
    save_association(tx, org, project, id, *source_id, candidate, branch, head, publication_run, &target.pin).await
}

async fn save_association(
    tx: &mut Transaction<'_, Postgres>, org: &str, project: &str, binding: Uuid,
    source: Uuid, candidate: Candidate<'_>, branch: &str, head: &str,
    publication_run: Option<&str>, pin: &SourceControlTarget,
) -> Result<(), ApiError> {
    let stored = sqlx::query("INSERT INTO factory_board_run_change_requests AS old
        (binding_id, org_id, project_id, source_id, provider, repository_id, number, request_url,
         approved_target, published_branch, publication_run_id)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
        ON CONFLICT (binding_id) DO UPDATE SET number=excluded.number, request_url=excluded.request_url,
        approved_target=excluded.approved_target, delivery_error=NULL, published_branch=excluded.published_branch,
        publication_run_id=excluded.publication_run_id
        WHERE old.org_id=excluded.org_id AND old.project_id=excluded.project_id AND old.source_id=excluded.source_id
        AND old.provider=excluded.provider AND old.repository_id=excluded.repository_id AND old.merge_head IS NULL")
        .bind(binding).bind(org).bind(project).bind(source).bind(candidate.provider).bind(candidate.repository)
        .bind(candidate.number).bind(candidate.url).bind(DbJson(pin)).bind(branch).bind(publication_run)
        .execute(&mut **tx).await.map_err(|error| match error.as_database_error().and_then(|cause| cause.constraint()) {
            Some("factory_github_candidate_publication_idx") => conflict("Candidate already belongs to another board run"),
            _ => storage_error(error),
        })?;
    if stored.rows_affected() != 1 { return Err(conflict("A merge has already been requested for this board run")); }
    if candidate.provider == "gitlab" {
        sqlx::query("UPDATE factory_board_items b SET metadata=COALESCE(metadata,'{}') || $4,
            revision=revision+1, changed_at=GREATEST(clock_timestamp(),changed_at+interval '1 millisecond'), updated_at=now()
            FROM factory_run_bindings r WHERE r.id=$1 AND b.id::text=r.work_item_id
            AND b.org_id=$2 AND b.factory_project_id=$3")
            .bind(binding).bind(org).bind(project)
            .bind(heads::review_reset(json!({"openPullRequestNumber":candidate.number,"pullRequestHeadSha":head})))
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
    approved_target: Option<DbJson<SourceControlTarget>>, delivery_error: Option<String>,
    card_id: Uuid, board: Option<String>, stages: DbJson<Vec<Value>>, stage_history: Value, revision: i32,
    premise_paused: bool,
}

impl BoardRequest {
    fn candidate(&self) -> Candidate<'_> {
        Candidate { provider: &self.provider, repository: self.repository_id, number: self.number, url: &self.request_url }
    }
    fn approved(&self) -> Option<&str> {
        let sha = self.metadata["reviewedHeadSha"].as_str().filter(|sha| valid_sha(sha))?;
        if self.metadata.get("variantGroup").is_some() && self.metadata["variantWinnerHead"] != sha { return None; }
        (self.metadata["reviewVerdict"] == "approve" && self.metadata["reviewedPullRequestNumber"] == self.number
            && self.metadata["openPullRequestNumber"] == self.number && self.metadata["pullRequestHeadSha"] == sha).then_some(sha)
    }
    fn response(&self) -> BoardResponse<'_> {
        BoardResponse { binding_id: self.binding_id, provider: &self.provider, number: self.number, request_url: &self.request_url,
            head_sha: self.merge_head.as_deref().or_else(|| self.metadata["pullRequestHeadSha"].as_str()),
            eligible: !self.premise_paused && !self.issue_updated && self.delivery_error.is_none() && self.approved_target.is_some()
                && (self.merge_head.is_some() || self.approved().is_some()),
            merged_sha: self.merged_sha.as_deref(), issue_updated: self.issue_updated,
            delivery_error: self.delivery_error.as_deref() }
    }
}

#[derive(Serialize)]
struct BoardResponse<'a> {
    binding_id: Uuid, provider: &'a str, number: i64, request_url: &'a str,
    head_sha: Option<&'a str>, eligible: bool, merged_sha: Option<&'a str>, issue_updated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    delivery_error: Option<&'a str>,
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

const CONNECTION_REVOKED: &str = "Board change request not delivered: the approved source-control connection changed or was revoked.";
const CONNECTION_UNPINNED: &str = "Board change request not delivered: no source-control connection was recorded for this candidate.";

async fn refuse_delivery(tx: Transaction<'_, Postgres>, id: Uuid, reason: &str) -> Result<BoardRequest, ApiError> {
    let mut tx = tx;
    sqlx::query("UPDATE factory_board_run_change_requests SET delivery_error=$2 WHERE binding_id=$1")
        .bind(id).bind(reason).execute(&mut *tx).await.map_err(storage_error)?;
    tx.commit().await.map_err(storage_error)?;
    Err(conflict(reason))
}

async fn lock_approved_target(
    storage: &ProjectReads, db: &mut PgConnection, scope: &ProjectScope, row: &BoardRequest,
) -> Result<Result<Target, &'static str>, ApiError> {
    let Some(DbJson(pin)) = row.approved_target.as_ref() else { return Ok(Err(CONNECTION_UNPINNED)); };
    let same = target(&storage.github_endpoint, db, scope.org_id(), &scope.project_id().to_string(), row.candidate(), &row.external_id).await;
    match same {
        Ok(current) if &current.pin == pin => Ok(Ok(current)),
        Ok(_) => Ok(Err(CONNECTION_REVOKED)),
        Err(error) if error.status() == StatusCode::NOT_FOUND => Ok(Err(CONNECTION_REVOKED)),
        Err(error) => Err(error),
    }
}

async fn merge_once(storage: &ProjectReads, scope: &ProjectScope, id: Uuid, sha: &str) -> Result<BoardRequest, ApiError> {
    let mut tx = storage.pool.begin().await.map_err(storage_error)?;
    let mut row = load(&mut tx, scope, id, "AND a.binding_id=$3 FOR UPDATE OF a,b").await?;
    if let Some(reason) = row.delivery_error.as_deref() { return Err(conflict(reason)); }
    if row.merge_head.is_none() {
        if row.premise_paused { return Err(conflict("A required finding is no longer current")); }
        if row.approved() != Some(sha) { return Err(conflict("The current candidate head needs approval")); }
        sqlx::query("UPDATE factory_board_run_change_requests SET merge_head=$2 WHERE binding_id=$1")
            .bind(id).bind(sha).execute(&mut *tx).await.map_err(storage_error)?;
        tx.commit().await.map_err(storage_error)?;
        tx = storage.pool.begin().await.map_err(storage_error)?;
        row = load(&mut tx, scope, id, "AND a.binding_id=$3 FOR UPDATE OF a,b").await?;
    }
    if let Some(reason) = row.delivery_error.as_deref() { return Err(conflict(reason)); }
    if row.merge_head.as_deref() != Some(sha) { return Err(conflict("Merge approval changed; reload the candidate")); }
    if row.merged_sha.is_some() { return Ok(row); }
    require_current_findings(&mut tx, scope.org_id(), &scope.project_id().to_string(), id).await?;
    let target = match lock_approved_target(storage, &mut tx, scope, &row).await? {
        Ok(target) => target,
        Err(reason) => return refuse_delivery(tx, id, reason).await,
    };
    let Some(provider) = provider::Connection::open(storage, scope.org_id(), &scope.project_id().to_string(), &target).await? else {
        return refuse_delivery(tx, id, CONNECTION_REVOKED).await;
    };
    let merged = provider.merged(&row, sha).await?;
    let completion = match card_completion(&mut tx, scope, &row).await {
        Ok(completion) => completion,
        Err(error) if merged.is_none() && error.status() == StatusCode::CONFLICT => {
            clear_merge_head(&mut tx, id, sha).await?;
            tx.commit().await.map_err(storage_error)?;
            return Err(error);
        }
        Err(error) => return Err(error),
    };
    let revision = if let Some(commit) = merged { commit } else {
        use scarlett_runtime::pg::station_external;
        let Some(token) = station_external::claim_board_merge(&storage.pool, scope.org_id(), &scope.project_id().to_string(),
            row.board.as_deref().map_or("work", |lane| lane), row.metadata["repoArea"].as_str(), row.card_id)
            .await.map_err(storage_error)? else {
            clear_merge_head(&mut tx, id, sha).await?;
            tx.commit().await.map_err(storage_error)?;
            return Err(conflict("Merge station full or main is red for this area; retry after recovery"));
        };
        let outcome = perform_merge(&provider, &row, sha).await;
        station_external::release(&storage.pool, token).await.map_err(storage_error)?;
        match outcome {
            Ok(commit) => commit,
            Err(provider::MergeFailure::Refused(error)) => {
                refresh_refused_head(&mut tx, scope, &row, &provider, sha).await?;
                tx.commit().await.map_err(storage_error)?;
                return Err(error);
            }
            Err(provider::MergeFailure::Unknown(error)) => return Err(error),
        }
    };
    let project = scope.project_id().to_string();
    let source = target.pin.repository_id.to_string();
    let delivery = scarlett_runtime::run_api::outcome_queue::Delivery {
        org: scope.org_id(), project: &project, revision: &revision, baseline: None,
        repository_id: Some(&source), repository: Some(&target.pin.repository), branch: None,
    };
    delivery.enqueue_card(&mut tx,id,&row.card_id.to_string()).await
        .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR,"Could not record the merged outcome"))?;
    if let Some(stage) = completion { complete_card(&mut tx, scope, &row, &stage).await?; }
    sqlx::query("UPDATE factory_board_run_change_requests SET merged_sha=$2 WHERE binding_id=$1 AND org_id=$3 AND project_id=$4")
        .bind(id).bind(sha).bind(scope.org_id()).bind(&project).execute(&mut *tx).await.map_err(storage_error)?;
    row.merged_sha = Some(sha.to_owned());
    tx.commit().await.map_err(storage_error)?;
    Ok(row)
}

async fn perform_merge(provider: &provider::Connection<'_>, row: &BoardRequest, sha: &str) -> Result<String, provider::MergeFailure> {
    use provider::MergeFailure::{Refused, Unknown};
    if row.approved() != Some(sha) { return Err(Refused(conflict("The current candidate head needs approval"))); }
    provider.ready(row, sha).await.map_err(|error| {
        if error.status() == StatusCode::CONFLICT { Refused(error) } else { Unknown(error) }
    })?;
    provider.merge(row, sha).await
}

async fn refresh_refused_head(db: &mut PgConnection, scope: &ProjectScope, row: &BoardRequest,
    provider: &provider::Connection<'_>, sha: &str) -> Result<(), ApiError> {
    if let Ok(Some(head)) = provider.current_open_head(row).await {
        if let Some(before) = row.metadata["pullRequestHeadSha"].as_str() {
            heads::advance(db, scope.org_id(), &scope.project_id().to_string(), row.card_id,
                row.number, before, &head).await.map_err(storage_error)?;
        }
    }
    clear_merge_head(db, row.binding_id, sha).await
}

async fn clear_merge_head(db: &mut PgConnection, id: Uuid, sha: &str) -> Result<(), ApiError> {
    sqlx::query("UPDATE factory_board_run_change_requests SET merge_head=NULL WHERE binding_id=$1 AND merge_head=$2 AND merged_sha IS NULL")
        .bind(id).bind(sha).execute(db).await.map_err(storage_error)?;
    Ok(())
}

async fn card_completion(db: &mut PgConnection, scope: &ProjectScope, row: &BoardRequest) -> Result<Option<String>, ApiError> {
    use scarlett_runtime::boards::{board_flow, compile_stored_board, StoredBoard};
    let project = scope.project_id().to_string();
    let board_key = row.board.as_deref().unwrap_or("work");
    let stored = crate::units::intake_registry::load_board_definition(db, scope.org_id(), &project, board_key)
        .await.map_err(|_| completion_unavailable())?.ok_or_else(completion_unavailable)?;
    let stored: StoredBoard = serde_json::from_value(stored.definition).map_err(|_| completion_unavailable())?;
    let board = compile_stored_board(&stored, None).map_err(|_| completion_unavailable())?;
    let done = board_flow(&board).completed.filter(|phase| board.is_terminal(&phase.phase))
        .ok_or_else(|| conflict("The board has no completion phase"))?.phase;
    let [current] = row.stages.0.as_slice() else { return Err(conflict("The card has no single current phase")); };
    let current = current.as_str().ok_or_else(completion_unavailable)?;
    if current == done.as_str() { return Ok(None); }
    if board.is_terminal(current) || !board.allows_transition(current, &done) {
        return Err(conflict("The current board phase does not allow completion"));
    }
    Ok(Some(done))
}

async fn complete_card(db: &mut PgConnection, scope: &ProjectScope, row: &BoardRequest, stage: &str) -> Result<(), ApiError> {
    use chrono::{DateTime, SecondsFormat, Utc};
    use scarlett_core::board_engine::transition_apply::DISPATCHER_ACTOR_ID;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT date_trunc('milliseconds', clock_timestamp())")
        .fetch_one(&mut *db).await.map_err(storage_error)?;
    let stages = [json!(stage)];
    let history = crate::units::work_item_card_update::apply_stage_transition(
        row.stage_history.clone(), &row.stages.0, &stages, DISPATCHER_ACTOR_ID,
        &now.to_rfc3339_opts(SecondsFormat::Millis, true),
    ).ok_or_else(completion_unavailable)?;
    let revision = row.revision.checked_add(1).ok_or_else(completion_unavailable)?;
    sqlx::query("UPDATE factory_board_items SET stages=$2, stage_history=$3, revision=$4, updated_at=$5,
        changed_at=GREATEST($5, changed_at+interval '1 millisecond'), autonomy_armed_at=NULL WHERE id=$1")
        .bind(row.card_id).bind(DbJson(stages)).bind(history).bind(revision).bind(now)
        .execute(&mut *db).await.map_err(storage_error)?;
    let project = scope.project_id().to_string();
    crate::units::feed_events::bump_board_version(db, scope.org_id(), &project).await.map_err(storage_error)?;
    Ok(())
}

fn completion_unavailable() -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "The board completion rules could not be loaded")
}

async fn update_issue(storage: &ProjectReads, scope: &ProjectScope, id: Uuid) -> Result<BoardRequest, ApiError> {
    let mut tx = storage.pool.begin().await.map_err(storage_error)?;
    let mut row = load(&mut tx, scope, id, "AND a.binding_id=$3 FOR UPDATE OF a").await?;
    if let Some(reason) = row.delivery_error.as_deref() { return Err(conflict(reason)); }
    if !row.issue_updated && row.merged_sha.is_some() {
        let target = match lock_approved_target(storage, &mut tx, scope, &row).await? {
            Ok(target) => target,
            Err(reason) => return refuse_delivery(tx, id, reason).await,
        };
        let Some(provider) = provider::Connection::open(storage, scope.org_id(), &scope.project_id().to_string(), &target).await? else {
            return refuse_delivery(tx, id, CONNECTION_REVOKED).await;
        };
        provider.close_issue(&row, target.issue).await?;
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

struct Target { installation: Option<u64>, pin: SourceControlTarget, issue: u64 }

async fn target(github: &crate::github_endpoint::GithubEndpoint, db: &mut PgConnection, org: &str, project: &str, candidate: Candidate<'_>, source: &str) -> Result<Target, ApiError> {
    let repositories = sqlx::query_as::<_, RepositoryConnection>(REPOSITORY)
        .bind(org).bind(project).bind(candidate.provider).bind(candidate.repository.to_string())
        .fetch_all(db).await.map_err(storage_error)?;
    let [(installation, host, slug, connection_id, installation_id, repository_id)] = repositories.as_slice() else { return Err(not_found()); };
    let repository = candidate.repository.to_string();
    let number = candidate.number;
    let source = source.strip_prefix("issue:").unwrap_or(source);
    let (installation, host, issue) = if candidate.provider == "github" {
        let key = format!("github:{repository}:issue:");
        let issue = source.strip_prefix(&key).and_then(|value| value.parse::<u64>().ok());
        let pull_number = u64::try_from(number).map_err(|_| not_found())?;
        if candidate.url != github.pull_url(slug, pull_number) { return Err(not_found()); }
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
    let (host, repository) = match host {
        Some(host) => (host, repository),
        None => ("github.com".to_owned(), slug.clone()),
    };
    let pin = SourceControlTarget { connection_id: *connection_id, installation_id: *installation_id,
        repository_id: *repository_id, host, repository };
    Ok(Target { installation, pin, issue })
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
