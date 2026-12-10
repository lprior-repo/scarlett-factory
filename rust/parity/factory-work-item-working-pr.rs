//! Local, project-scoped selection of a card's working pull request.

use std::sync::Arc;

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::{Acquire, PgConnection, PgPool, types::Json};

use crate::original::{self, Original};

use super::factory_feed_events::{Feed, bump_board_version};
use super::factory_intake_registry::{RegistryError, review_placements_kept};
use super::factory_metrics_storage::SplitWindow;
use super::factory_projects::is_uuid;
use super::factory_work_item_parent;
use super::factory_work_item_patch_source::json_changed;
use super::factory_work_item_patch_store::{legacy_card_wire, legacy_review_in_use};
use super::factory_work_item_split_migration::copy_legacy_card;
use super::factory_work_item_wire::{CardWireError, card_wire, retained_review_card_wire};
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const NOT_LINKED: &str = "That pull request is not linked to this card.";
const NOT_OPEN: &str = "That pull request is closed.";

#[derive(Debug, thiserror::Error)]
enum WriteError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Wire(#[from] CardWireError),
    #[error(transparent)]
    Registry(#[from] RegistryError),
}

#[derive(sqlx::FromRow)]
struct CardRow {
    board: Value,
    work_item_id: String,
}

const CARD: &str = "SELECT to_jsonb(b) AS board, b.work_item_id \
    FROM factory_board_items b WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id = $3::uuid";
const LOCKED_CARD: &str = "SELECT to_jsonb(b) AS board, b.work_item_id \
    FROM factory_board_items b WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id = $3::uuid \
    FOR UPDATE OF b";

#[derive(Clone, Copy)]
struct Selection {
    number: i64,
    expected_revision: i64,
}

enum Decision {
    Updated { item: Value, changed: bool },
    NotFound,
    NotLinked,
    NotOpen,
    Stale,
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    // The outer gate reproduces host/origin and method misses before dispatch (factory-router.rs:37-50; factory-request-gate.rs:271-297).
    if !matches!(original, Original::Disabled) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path((project, work_item))) = path else {
        // The shipped working-PR route resolves invalid projects as 404 (work-items.js:271-281).
        return bad_request(
            StatusCode::NOT_FOUND,
            "Project not found",
            request.headers(),
        );
    };
    let exists = project_exists(&storage.pool, &project).await;
    match exists {
        Ok(true) => {}
        Ok(false) => {
            return bad_request(
                StatusCode::NOT_FOUND,
                "Project not found",
                request.headers(),
            );
        }
        Err(error) => {
            eprintln!("Native working pull request project lookup failed: {error}");
            return bad_request(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                request.headers(),
            );
        }
    }
    if !is_uuid(&work_item) {
        return bad_request(
            StatusCode::NOT_FOUND,
            "Work item not found",
            request.headers(),
        );
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return bad_request(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body too large",
            &parts.headers,
        );
    };
    let text = String::from_utf8_lossy(&bytes);
    let parsed = serde_json::from_str::<Value>(text.strip_prefix('\u{feff}').unwrap_or(&text));
    let Some(selection) = parsed.ok().as_ref().and_then(parse_selection) else {
        return bad_request(
            StatusCode::BAD_REQUEST,
            "invalid_working_pull_request",
            &parts.headers,
        );
    };
    match select_working_pr(
        &storage.pool,
        &storage.split_window,
        &project,
        &work_item,
        selection,
    )
    .await
    {
        Ok(Decision::Updated { item, changed }) => {
            if changed {
                feed.touch(&project);
            }
            audit(&storage.pool, &project, &item, &parts.headers).await;
            native_json(StatusCode::OK, json!({"workItem":item}), &parts.headers)
        }
        Ok(Decision::NotFound) => {
            bad_request(StatusCode::NOT_FOUND, "Work item not found", &parts.headers)
        }
        Ok(Decision::NotLinked) => native_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"error":"pull_request_not_linked","message":NOT_LINKED}),
            &parts.headers,
        ),
        Ok(Decision::NotOpen) => native_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"error":"pull_request_not_open","message":NOT_OPEN}),
            &parts.headers,
        ),
        Ok(Decision::Stale) => native_json(
            StatusCode::CONFLICT,
            json!({"error":"stale"}),
            &parts.headers,
        ),
        Err(error) => {
            eprintln!("Native working pull request update failed: {error}");
            bad_request(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                &parts.headers,
            )
        }
    }
}

fn bad_request(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error":message}), headers)
}

async fn project_exists(pool: &PgPool, project: &str) -> Result<bool, sqlx::Error> {
    if !is_uuid(project) {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)",
    )
    .bind(LOCAL)
    .bind(project)
    .fetch_one(pool)
    .await
}

fn parse_selection(value: &Value) -> Option<Selection> {
    let number = value.get("pullRequest")?.as_f64()?;
    let expected_revision = value.get("expectedRevision")?.as_f64()?;
    (number > 0.0
        && expected_revision >= 0.0
        && number <= MAX_SAFE_INTEGER
        && expected_revision <= MAX_SAFE_INTEGER
        && number.fract() == 0.0
        && expected_revision.fract() == 0.0)
        .then_some(Selection {
            number: number as i64,
            expected_revision: expected_revision as i64,
        })
}

/// Legacy cards keep their only source in `work_items.external_source` (base.js:toWorkItem), so
/// selection resolves from that row alone. None when the card is not a legacy card, which falls
/// through to the split path as factory-work-item-patch-store.rs patch_legacy does.
async fn select_legacy(
    pool: &PgPool,
    project: &str,
    work_item: &str,
    selection: Selection,
) -> Result<Option<Decision>, WriteError> {
    let table_exists: bool = sqlx::query_scalar("SELECT to_regclass('work_items') IS NOT NULL")
        .fetch_one(pool)
        .await?;
    if !table_exists {
        return Ok(None);
    }
    let row: Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(w) FROM work_items w \
         WHERE w.org_id = $1 AND w.id = $2::uuid \
           AND NOT EXISTS (SELECT 1 FROM factory_board_items b WHERE b.org_id = w.org_id AND b.id = w.id) \
           AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.org_id = w.org_id AND t.id = w.id)",
    )
    .bind(LOCAL)
    .bind(work_item)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    if row["factory_project_id"].as_str() != Some(project) {
        return Ok(Some(Decision::NotFound));
    }
    match legacy_pull_request(&row, selection.number) {
        None => Ok(Some(Decision::NotLinked)),
        Some(false) => Ok(Some(Decision::NotOpen)),
        Some(true) => update_legacy(pool, project, work_item, selection)
            .await
            .map(Some),
    }
}

/// Whether a legacy card's source is this pull request: Some(open) for a card whose own source is a
/// pull request and whose metadata names this number. Split from a legacy row by
/// splitLegacyWorkItem; the state is the provider state from base.js mergedState. None otherwise,
/// which the original refuses as not linked (routes/work-items.js:289-297 rejects github-pr/gitlab-pr).
fn legacy_pull_request(row: &Value, number: i64) -> Option<bool> {
    let source = row["external_source"].as_object()?;
    if source.get("type").and_then(Value::as_str) != Some("pull-request") {
        return None;
    }
    if matches!(
        source.get("integrationId").and_then(Value::as_str),
        Some("github" | "gitlab")
    ) {
        return None;
    }
    let metadata = &row["metadata"];
    if metadata["number"].as_i64() != Some(number) {
        return None;
    }
    Some(!matches!(
        metadata["state"].as_str(),
        Some("closed" | "merged")
    ))
}

/// Legacy update stores the working PR on the card row itself: applyUpdate always writes the metadata
/// keys and bumps revision and the board version, so the write never reports unchanged.
async fn update_legacy(
    pool: &PgPool,
    project: &str,
    work_item: &str,
    selection: Selection,
) -> Result<Decision, WriteError> {
    let (_guard, mut tx) = factory_work_item_parent::begin(pool, LOCAL, project).await?;
    let Some(row): Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(w) FROM work_items w \
         WHERE w.org_id = $1 AND w.factory_project_id = $2 AND w.id = $3::uuid \
           AND NOT EXISTS (SELECT 1 FROM factory_board_items b WHERE b.org_id = w.org_id AND b.id = w.id) \
           AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.org_id = w.org_id AND t.id = w.id) \
         FOR UPDATE OF w",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(work_item)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Decision::NotFound);
    };
    if row["revision"].as_i64() != Some(selection.expected_revision) {
        return Ok(Decision::Stale);
    }
    match legacy_pull_request(&row, selection.number) {
        None => return Ok(Decision::NotLinked),
        Some(false) => return Ok(Decision::NotOpen),
        Some(true) => {}
    }
    let review_in_use = legacy_review_in_use(&mut tx, LOCAL, project).await?;
    let metadata = with_working_pr(&row["metadata"], selection.number);
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let updated: Value = sqlx::query_scalar(
        "UPDATE work_items SET metadata = $4::jsonb, revision = revision + 1, \
           updated_at = $5::timestamptz \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid \
         RETURNING to_jsonb(work_items)",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(work_item)
    .bind(metadata)
    .bind(&now)
    .fetch_one(&mut *tx)
    .await?;
    let item = legacy_card_wire(&updated, review_in_use)?;
    tx.commit().await?;
    bump_board_version(pool, LOCAL, project).await?;
    Ok(Decision::Updated {
        item,
        changed: true,
    })
}

/// Mirrors routes/work-items.js:299-324. These keys belong to the card, not its provider source.
fn with_working_pr(metadata: &Value, number: i64) -> Value {
    let mut metadata = metadata.as_object().cloned().unwrap_or_default();
    metadata.insert("openPullRequestNumber".into(), json!(number));
    metadata.insert("pullRequestHeadSha".into(), Value::Null);
    metadata.insert("pullRequestHeadAt".into(), Value::Null);
    metadata.insert("pullRequestHeadDeliveryId".into(), Value::Null);
    Value::Object(metadata)
}

async fn select_working_pr(
    pool: &PgPool,
    window: &SplitWindow,
    project: &str,
    work_item: &str,
    selection: Selection,
) -> Result<Decision, WriteError> {
    // base.js:1020-1025 copies a missed card on lookup while split is pending; a card that is
    // already split is a no-op there, so this runs before every select, as factory-work-item-patch-store.rs does.
    if std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run") {
        if let Some(decision) = select_legacy(pool, project, work_item, selection).await? {
            return Ok(decision);
        }
    } else {
        copy_legacy_card(pool, window, LOCAL, Some(project), work_item).await?;
    }
    let mut conn = pool.acquire().await?;
    let Some(initial) = read_card(&mut conn, CARD, project, work_item).await? else {
        return Ok(Decision::NotFound);
    };
    let sources = read_sources(&mut conn, project, &initial.work_item_id).await?;
    let Some(source) = linked_source(&sources, selection.number) else {
        return Ok(Decision::NotLinked);
    };
    // The original rejects a card whose own source is a pull request before open-state checks
    // (routes/work-items.js:289-297).
    if sources
        .first()
        .is_some_and(|source| source["source_type"] == "pull-request")
    {
        return Ok(Decision::NotLinked);
    }
    if !is_open(source) {
        return Ok(Decision::NotOpen);
    }

    let mut tx = conn.begin().await?;
    let Some(mut current) = read_card(&mut tx, LOCKED_CARD, project, work_item).await? else {
        return Ok(Decision::NotFound);
    };
    if current.board["revision"].as_i64() != Some(selection.expected_revision) {
        return Ok(Decision::Stale);
    }
    let sources = read_sources(&mut tx, project, &current.work_item_id).await?;
    if !linked_source(&sources, selection.number).is_some_and(is_open) {
        return Ok(Decision::NotOpen);
    }
    // Retired Review placements (legacy-review.js): a project that still uses the Review board keeps
    // them there; otherwise they read as Work and the next write stores that placement.
    let legacy_review = current.board["board"] == "review";
    let kept = legacy_review && review_placements_kept(&mut tx, LOCAL, project).await?;
    if legacy_review && !kept {
        present_as_work(&mut current.board);
    }
    let Some(work): Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(w) FROM factory_work_items w \
         WHERE w.id = $1::uuid AND w.org_id = $2 AND w.factory_project_id = $3",
    )
    .bind(&current.work_item_id)
    .bind(LOCAL)
    .bind(project)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Decision::NotFound);
    };
    // Mirrors routes/work-items.js:299-324. These keys belong to the card, not its provider source.
    let metadata = with_working_pr(&current.board["metadata"], selection.number);
    let changed = json_changed(current.board.get("metadata"), Some(&metadata));
    if changed {
        let board_kind = current.board["board"].as_str().map(str::to_owned);
        let stages = current.board["stages"].clone();
        let stage_history = current.board["stage_history"].clone();
        current.board = sqlx::query_scalar(
            "UPDATE factory_board_items b SET metadata = $3, board = $4, stages = $5, \
             stage_history = $6, revision = revision + 1, \
             updated_at = date_trunc('milliseconds', statement_timestamp()), \
             changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), \
               date_trunc('milliseconds', changed_at) + interval '1 millisecond') \
             WHERE org_id = $1 AND id = $2::uuid RETURNING to_jsonb(b)",
        )
        .bind(LOCAL)
        .bind(work_item)
        .bind(metadata)
        .bind(board_kind)
        .bind(stages)
        .bind(stage_history)
        .fetch_one(&mut *tx)
        .await?;
    }
    let item = if kept {
        retained_review_card_wire(&current.board, &work, &sources)?
    } else {
        card_wire(&current.board, &work, &sources)?
    };
    tx.commit().await?;
    drop(conn);
    if changed {
        bump_board_version(pool, LOCAL, project).await?;
    }
    Ok(Decision::Updated { item, changed })
}

async fn read_card(
    conn: &mut PgConnection,
    query: &str,
    project: &str,
    id: &str,
) -> Result<Option<CardRow>, sqlx::Error> {
    sqlx::query_as(query)
        .bind(LOCAL)
        .bind(project)
        .bind(id)
        .fetch_optional(conn)
        .await
}

async fn read_sources(
    conn: &mut PgConnection,
    project: &str,
    work_item: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    let Json(sources) = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.role IS NOT DISTINCT FROM 'attached', s.created_at, s.id), '[]'::jsonb) \
         FROM factory_work_item_sources s \
         WHERE s.org_id = $1 AND s.factory_project_id = $2 AND s.work_item_id = $3",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(work_item)
    .fetch_one(conn)
    .await?;
    Ok(sources)
}

/// The Work placement a retired Review row reads as (legacy-review.js readLegacyReviewRow): `review` stages and
/// history entries read as `pr-review`.
fn present_as_work(board: &mut Value) {
    board["board"] = json!("work");
    if let Some(stages) = board.get_mut("stages").and_then(Value::as_array_mut) {
        for stage in stages
            .iter_mut()
            .filter(|stage| stage.as_str() == Some("review"))
        {
            *stage = json!("pr-review");
        }
    }
    if let Some(history) = board.get_mut("stage_history").and_then(Value::as_array_mut) {
        for entry in history.iter_mut() {
            if entry.get("stage").and_then(Value::as_str) == Some("review") {
                entry["stage"] = json!("pr-review");
            }
        }
    }
}

fn linked_source(sources: &[Value], number: i64) -> Option<&Value> {
    sources.iter().find(|source| {
        source["source_type"] == "pull-request"
            && ["githubPullRequestNumber", "gitlabMergeRequestIid", "number"]
                .iter()
                .find_map(|key| {
                    source["metadata"]
                        .get(*key)
                        .filter(|value| !value.is_null())
                })
                .and_then(Value::as_f64)
                == Some(number as f64)
    })
}

fn is_open(source: &Value) -> bool {
    let metadata = &source["metadata"];
    let state = source
        .get("state")
        .filter(|value| !value.is_null())
        .unwrap_or(&metadata["state"]);
    !matches!(state.as_str(), Some("closed" | "merged")) && metadata["merged"] != true
}

async fn audit(pool: &PgPool, project: &str, item: &Value, headers: &axum::http::HeaderMap) {
    let event = super::factory_audit_write::Event {
        org: LOCAL,
        actor: LOCAL,
        project,
        action: "factory.work_item.updated",
        targets: json!([{"type":"work_item","id":item.get("id"),"name":item.get("title")}]),
        metadata: json!({"fields":["metadata"]}),
    };
    if let Err(error) = super::factory_audit_write::record(pool, event, headers).await {
        eprintln!("Native working pull request audit failed: {error}");
    }
}
