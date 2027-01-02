use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use crate::units::ProjectReads;
use crate::units::contract::{ApiError, ApiPrincipal, ProjectScope, RequestId};

const MAX_ATTEMPTS: i64 = 50;

const CARD: &str = "
    SELECT b.metadata->>'objectiveId' AS goal,
        EXISTS (SELECT 1 FROM factory_work_item_landings l WHERE l.org_id=b.org_id
            AND l.factory_project_id=b.factory_project_id AND l.work_item_id=b.work_item_id) AS integrated,
        COALESCE(b.metadata->>'reviewVerdict'='approve'
            AND b.metadata->>'reviewedHeadSha'=b.metadata->>'pullRequestHeadSha',false) AS verified,
        EXISTS (SELECT 1 FROM factory_pending_starts p JOIN factory_run_bindings r ON r.id::text=p.binding_id
            WHERE p.org_id=b.org_id AND p.factory_project_id=b.factory_project_id
            AND r.org_id=b.org_id AND r.factory_project_id=b.factory_project_id AND r.work_item_id=b.id::text
            AND p.status IN ('pending','retry','leased')) AS queued,
        engineering_paused(b.org_id,b.factory_project_id,b.id) AS paused
    FROM factory_board_items b WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.id=$3";

const ATTEMPTS: &str = "
    SELECT started.run_id,started.role,started.attempt,COALESCE(ended.model,started.model) AS model,
        started.at AS started_at,ended.at AS ended_at,
        COALESCE(ended.outcome,o.end_reason) AS outcome,ended.failure_class AS failure,
        ended.tokens,ended.cost_usd::float8 AS cost_usd,
        COALESCE(o.session_id,bound.session_id) AS session_id,COALESCE(o.thread_id,bound.thread_id) AS thread_id
    FROM scarlett.event started
    LEFT JOIN scarlett.event ended ON ended.idem_key='run:' || started.run_id || ':end' AND ended.kind='run_end'
        AND ended.org_id=started.org_id AND ended.factory_project_id=started.factory_project_id
        AND ended.work_item_id=started.work_item_id
    LEFT JOIN factory_open_runs o ON o.kickoff_id=started.run_id AND o.org_id=started.org_id
        AND o.factory_project_id=started.factory_project_id AND o.work_item_id=started.work_item_id
    LEFT JOIN LATERAL (
        SELECT r.session_id,r.thread_id FROM factory_pending_starts p JOIN factory_run_bindings r ON r.id::text=p.binding_id
        WHERE p.org_id=started.org_id AND p.factory_project_id=started.factory_project_id
            AND r.org_id=started.org_id AND r.factory_project_id=started.factory_project_id
            AND r.work_item_id=started.work_item_id
            AND substring(started.run_id FROM '^factory-kickoff:(.+):[0-9]+$') IN (p.kickoff_key,p.id::text)
        ORDER BY r.created_at DESC,r.id LIMIT 1
    ) bound ON o.kickoff_id IS NULL
    WHERE started.org_id=$1 AND started.factory_project_id=$2 AND started.work_item_id=$3 AND started.kind='run_start'
    ORDER BY started.at DESC,started.id DESC LIMIT $4";

#[derive(FromRow)]
struct CardRow {
    goal: Option<String>,
    integrated: bool,
    verified: bool,
    queued: bool,
    paused: bool,
}

#[derive(FromRow, Serialize)]
struct Attempt {
    run_id: String,
    role: Option<String>,
    attempt: Option<i64>,
    model: Option<String>,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    outcome: Option<String>,
    failure: Option<String>,
    tokens: Option<i64>,
    cost_usd: Option<f64>,
    session_id: Option<String>,
    thread_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Proposed,
    Queued,
    Running,
    Completed,
    Stopped,
    Verified,
    Integrated,
}

#[derive(Serialize)]
struct Observatory {
    card_id: Uuid,
    goal: Option<String>,
    stage: Stage,
    blocker: Option<String>,
    attempts: Vec<Attempt>,
}

fn stage(card: &CardRow, latest: Option<&Attempt>) -> Stage {
    if card.integrated {
        return Stage::Integrated;
    }
    match latest.map(|attempt| attempt.outcome.as_deref()) {
        Some(None) => Stage::Running,
        _ if card.queued => Stage::Queued,
        _ if card.verified => Stage::Verified,
        Some(Some("complete")) => Stage::Completed,
        Some(Some(_)) => Stage::Stopped,
        None => Stage::Proposed,
    }
}

fn blocker(card: &CardRow, stage: Stage, latest: Option<&Attempt>) -> Option<String> {
    if card.paused {
        return Some("Paused because a finding this work depends on was withdrawn".to_owned());
    }
    (stage == Stage::Stopped).then(|| {
        latest
            .and_then(|attempt| attempt.failure.as_deref().or(attempt.outcome.as_deref()))
            .map_or_else(|| "The last attempt stopped".to_owned(), |cause| format!("Last attempt: {}", cause.replace('_', " ")))
    })
}

fn card_id(uri: &Uri) -> Result<Uuid, ApiError> {
    let invalid = || ApiError::bad_request("Supply one card ID.");
    let raw = uri.query().filter(|raw| raw.len() <= 128).ok_or_else(invalid)?;
    let mut params = url::form_urlencoded::parse(raw.as_bytes());
    match (params.next(), params.next()) {
        (Some((name, value)), None) if name == "id" => Uuid::parse_str(&value).map_err(|_| invalid()),
        _ => Err(invalid()),
    }
}

async fn load(pool: &PgPool, scope: &ProjectScope, id: Uuid) -> Result<Observatory, ApiError> {
    let failed = |error: sqlx::Error| {
        tracing::error!(%error, "Card observatory lookup failed");
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Card observatory lookup failed")
    };
    let project = scope.project_id().to_string();
    let card: CardRow = sqlx::query_as(CARD)
        .bind(scope.org_id()).bind(&project).bind(id)
        .fetch_optional(pool).await.map_err(failed)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Card not found"))?;
    let attempts: Vec<Attempt> = sqlx::query_as(ATTEMPTS)
        .bind(scope.org_id()).bind(&project).bind(id.to_string()).bind(MAX_ATTEMPTS)
        .fetch_all(pool).await.map_err(failed)?;
    let stage = stage(&card, attempts.first());
    let blocker = blocker(&card, stage, attempts.first());
    Ok(Observatory { card_id: id, goal: card.goal, stage, blocker, attempts })
}

pub(super) async fn read(
    Extension(storage): Extension<ProjectReads>,
    Extension(scope): Extension<ProjectScope>,
    Extension(principal): Extension<ApiPrincipal>,
    Extension(request): Extension<RequestId>,
    uri: Uri,
) -> Response {
    let result = async {
        principal.require_user()?;
        load(&storage.pool, &scope, card_id(&uri)?).await
    }.await;
    match result {
        Ok(page) => Json(page).into_response(),
        Err(error) => error.encode_run_api(Some(request)),
    }
}
