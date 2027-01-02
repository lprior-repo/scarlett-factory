use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use crate::units::ProjectReads;
use crate::units::contract::{ApiError, ApiPrincipal, ProjectScope, RequestId};

#[cfg(test)]
#[path = "board_outcomes_tests.rs"]
mod tests;

pub(in crate::units) const PATH: &str = "/api/v1/board_items/outcomes";
mod observatory;
pub(in crate::units) const OBSERVATORY: &str = "/api/v1/board_items/observatory";
const MAX_CARDS: usize = 100;
const MAX_QUERY_BYTES: usize = 3 * (4 + MAX_CARDS * 37);

pub(in crate::units) fn router<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new().route(PATH, get(read)).route(OBSERVATORY, get(observatory::read))
}

const CARD_OUTCOMES: &str = "
    SELECT b.id AS card_id, started.run_id, ended.tokens, ended.cost_usd::float8 AS cost_usd,
           COALESCE(o.end_reason, ended.outcome) AS outcome,
           COALESCE(o.end_reason, ended.outcome, 'running') AS status,
           COALESCE(a.request_url, attached.url) AS request_url,
           evidence.checks,
           CASE WHEN evidence.checks IS NULL AND (landing.merge_commit_sha IS NOT NULL OR EXISTS (
               SELECT 1 FROM factory_run_bindings rb JOIN factory_board_run_change_requests cr
                 ON cr.org_id=rb.org_id AND cr.project_id=rb.factory_project_id AND cr.binding_id=rb.id
               WHERE rb.org_id=b.org_id AND rb.factory_project_id=b.factory_project_id AND rb.work_item_id=b.id::text AND cr.merged_sha IS NOT NULL
           )) THEN 'Missing outcome checks for merged work'
           WHEN evidence.checks IS NOT NULL AND started.run_id IS NULL THEN 'Missing run history'
           WHEN evidence.checks IS NOT NULL AND NOT EXISTS (SELECT 1 FROM factory_work_items wi
               WHERE wi.org_id=b.org_id AND wi.factory_project_id=b.factory_project_id AND wi.id::text=b.work_item_id) THEN 'Missing work item'
           END AS broken_link
    FROM factory_board_items b
    LEFT JOIN LATERAL (
        SELECT e.run_id FROM scarlett.event e
        WHERE e.work_item_id = b.id::text AND e.org_id = b.org_id
          AND e.factory_project_id = b.factory_project_id AND e.kind = 'run_start'
        ORDER BY e.at DESC, e.id DESC LIMIT 1
    ) started ON true
    LEFT JOIN scarlett.event ended ON ended.idem_key = 'run:' || started.run_id || ':end'
      AND ended.kind = 'run_end' AND ended.run_id = started.run_id AND ended.work_item_id = b.id::text
      AND ended.org_id = b.org_id AND ended.factory_project_id = b.factory_project_id
    LEFT JOIN factory_open_runs o ON o.kickoff_id = started.run_id AND o.work_item_id = b.id::text
      AND o.org_id = b.org_id AND o.factory_project_id = b.factory_project_id
    LEFT JOIN factory_pending_starts p ON o.kickoff_id IS NULL AND p.id = substring(started.run_id FROM
        '^factory-kickoff:([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}):[0-9]+$')::uuid
      AND p.org_id = b.org_id AND p.factory_project_id = b.factory_project_id
    LEFT JOIN factory_run_bindings r ON r.id = substring(
        COALESCE(o.binding_id, p.binding_id) FROM
        '^([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$')::uuid
      AND r.org_id = b.org_id AND r.factory_project_id = b.factory_project_id AND r.work_item_id = b.id::text
    LEFT JOIN LATERAL (
        SELECT change.request_url FROM factory_board_run_change_requests change
        JOIN factory_work_item_sources source ON source.id = change.source_id
          AND source.org_id = b.org_id AND source.factory_project_id = b.factory_project_id
          AND source.work_item_id = b.work_item_id
        WHERE change.binding_id = r.id AND change.org_id = b.org_id AND change.project_id = b.factory_project_id
    ) a ON true
    LEFT JOIN LATERAL (
        SELECT l.merge_commit_sha,l.run_id FROM factory_work_item_landings l
        WHERE l.org_id=b.org_id AND l.factory_project_id=b.factory_project_id AND l.work_item_id=b.work_item_id
        ORDER BY l.landed_at DESC,l.run_id DESC LIMIT 1
    ) landing ON true
    LEFT JOIN LATERAL (
        SELECT jsonb_agg(to_jsonb(item) ORDER BY item.merge_order DESC) AS checks FROM (
            SELECT c.merge_order,c.check_kind,c.merge_commit_sha,c.work_item_id,c.objective_id,c.key_result_id,
                c.result->>'parent' AS parent,c.outcome_input->'spec'->>'kind' AS spec_kind,c.before_value,c.after_value,c.outcome_change,c.expected_delta,
                c.status,c.verdict,c.failure_reason,c.settled_at,
                CASE WHEN c.work_item_id IS NULL OR c.work_item_id<>b.work_item_id THEN 'missing_work_item'
                     WHEN nullif(c.objective_id,'') IS NULL THEN 'missing_goal'
                     WHEN nullif(c.key_result_id,'') IS NULL THEN 'missing_key_result'
                     WHEN c.status IN ('passed','failed') AND (c.before_value IS NULL OR c.after_value IS NULL) THEN 'missing_telemetry'
                     ELSE c.link_status END AS link_status
            FROM scarlett_post_merge_checks c
            WHERE c.org_id=b.org_id AND c.project_id=b.factory_project_id AND
               (c.board_card_id=b.id OR (c.board_card_id IS NULL AND (c.work_item_id=b.work_item_id OR c.run_id=landing.run_id)))
               AND (landing.merge_commit_sha IS NULL OR (c.merge_commit_sha=landing.merge_commit_sha AND c.run_id=landing.run_id))
               AND (c.outcome_input IS NOT NULL OR c.status IN ('passed','failed') OR c.check_kind='specification' AND NOT EXISTS (
                   SELECT 1 FROM scarlett_post_merge_checks k WHERE k.org_id=c.org_id AND k.project_id=c.project_id AND k.run_id=c.run_id
                     AND k.merge_commit_sha=c.merge_commit_sha AND k.check_kind='benchmark' AND k.outcome_input IS NOT NULL))
            ORDER BY c.merge_order DESC LIMIT 4
        ) item
    ) evidence ON true
    LEFT JOIN LATERAL (
        SELECT src.url FROM factory_work_item_sources src
        WHERE a.request_url IS NULL AND b.metadata->>'pullRequestRunId' = started.run_id
          AND src.work_item_id = b.work_item_id AND src.org_id = b.org_id
          AND src.factory_project_id = b.factory_project_id AND src.source_type = 'pull-request'
          AND src.role = 'attached' AND src.metadata->'factoryAuthored' = 'true'::jsonb
          AND src.metadata->'githubPullRequestNumber' = b.metadata->'openPullRequestNumber'
        ORDER BY src.created_at DESC, src.id DESC LIMIT 1
    ) attached ON true
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id = ANY($3)
    ORDER BY array_position($3, b.id)";

#[derive(FromRow)]
struct OutcomeRow {
    card_id: Uuid,
    run_id: Option<String>,
    status: String,
    tokens: Option<i64>,
    cost_usd: Option<f64>,
    outcome: Option<String>,
    request_url: Option<String>,
    checks: Option<serde_json::Value>,
    broken_link: Option<String>,
}

#[derive(Serialize)]
struct Page {
    data: Vec<CardOutcome>,
}

#[derive(Serialize)]
struct CardOutcome {
    card_id: Uuid,
    run: Option<RunOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checks: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    broken_link: Option<String>,
}

#[derive(Serialize)]
struct RunOutcome {
    id: String,
    status: String,
    usage: Usage,
    outcome: Option<String>,
    request_url: Option<String>,
}

#[derive(Serialize)]
struct Usage {
    tokens: Option<i64>,
    cost_usd: Option<f64>,
}

impl From<OutcomeRow> for CardOutcome {
    fn from(row: OutcomeRow) -> Self {
        let run = row.run_id.map(|id| RunOutcome {
            id,
            status: row.status,
            usage: Usage { tokens: row.tokens, cost_usd: row.cost_usd },
            outcome: row.outcome,
            request_url: row.request_url.filter(|url| safe_request_url(url)),
        });
        Self { card_id: row.card_id, run, checks: row.checks, broken_link: row.broken_link }
    }
}

fn safe_request_url(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|parsed| {
        matches!(parsed.scheme(), "http" | "https") && parsed.has_host()
            && parsed.username().is_empty() && parsed.password().is_none()
    })
}

fn card_ids(uri: &Uri) -> Result<Vec<Uuid>, ApiError> {
    let invalid = || ApiError::bad_request("Supply 1–100 comma-separated card IDs.");
    let raw = uri.query().filter(|raw| raw.len() <= MAX_QUERY_BYTES).ok_or_else(invalid)?;
    let mut params = url::form_urlencoded::parse(raw.as_bytes());
    let (Some((name, value)), None) = (params.next(), params.next()) else {
        return Err(invalid());
    };
    if name != "ids" {
        return Err(invalid());
    }
    let count = value.split(',').count();
    if count > MAX_CARDS {
        return Err(invalid());
    }
    value.split(',').map(|id| Uuid::parse_str(id).map_err(|_| invalid())).collect()
}

async fn page(pool: &PgPool, scope: &ProjectScope, ids: &[Uuid]) -> Result<Page, ApiError> {
    let rows: Vec<OutcomeRow> = sqlx::query_as(CARD_OUTCOMES)
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(ids)
        .fetch_all(pool)
        .await
        .map_err(|error| {
            tracing::error!(%error, "Board outcomes lookup failed");
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Board outcomes lookup failed")
        })?;
    Ok(Page { data: rows.into_iter().map(CardOutcome::from).collect() })
}

async fn read(
    Extension(storage): Extension<ProjectReads>,
    Extension(scope): Extension<ProjectScope>,
    Extension(principal): Extension<ApiPrincipal>,
    Extension(request): Extension<RequestId>,
    uri: Uri,
) -> Response {
    let result = async {
        principal.require_user()?;
        let ids = card_ids(&uri)?;
        page(&storage.pool, &scope, &ids).await
    }.await;
    match result {
        Ok(page) => Json(page).into_response(),
        Err(error) => error.encode_run_api(Some(request)),
    }
}
