//! Local, project-scoped selection of a card's working pull request.

use std::sync::Arc;

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::{Acquire, PgConnection, PgPool, types::Json};

use crate::original::{self, Original};

use super::factory_feed_events::{Feed, bump_board_version};
use super::factory_metrics_storage::split_migration_pending_on;
use super::factory_projects::is_uuid;
use super::factory_work_item_parent::needs_legacy_card;
use super::factory_work_item_patch_source::json_changed;
use super::factory_work_item_wire::{CardWireError, card_wire};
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
    Legacy,
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    // The outer gate reproduces host/origin and method misses before dispatch (factory-router.rs:37-50; factory-request-gate.rs:271-297).
    if !matches!(original, Original::Disabled)
        || std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").is_ok_and(|mode| mode == "dry-run")
    {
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
    match select_working_pr(&storage.pool, &project, &work_item, selection).await {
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
        // Preserve Node fallback only for migration-era legacy rows: base.js:1020-1025.
        // Retired Review cards still use the legacy projection in routes/work-items.js:289-324.
        Ok(Decision::Legacy) => {
            original::proxy(
                State(original),
                Request::from_parts(parts, Body::from(bytes)),
            )
            .await
        }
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

async fn select_working_pr(
    pool: &PgPool,
    project: &str,
    work_item: &str,
    selection: Selection,
) -> Result<Decision, WriteError> {
    let mut conn = pool.acquire().await?;
    // The shipped split store copies a legacy row only while migration is pending (base.js:1020-1025).
    let Some(initial) = read_card(&mut conn, CARD, project, work_item).await? else {
        if !needs_legacy_card(&mut conn, LOCAL, work_item).await? {
            return Ok(Decision::NotFound);
        }
        return Ok(
            if split_migration_pending_on(&mut conn, LOCAL, project).await? {
                Decision::Legacy
            } else {
                Decision::NotFound
            },
        );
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
    // The source route still handles the legacy Review projection (routes/work-items.js:305-324).
    if current.board["board"] == "review" {
        // Wire conversion deliberately defers retired Review placements to the split migration.
        return Ok(Decision::Legacy);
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
        return Ok(
            if split_migration_pending_on(&mut tx, LOCAL, project).await? {
                Decision::Legacy
            } else {
                Decision::NotFound
            },
        );
    };
    let patch = json!({
        "openPullRequestNumber": selection.number,
        "pullRequestHeadSha": null,
        "pullRequestHeadAt": null,
        "pullRequestHeadDeliveryId": null
    });
    // Mirrors routes/work-items.js:299-324. These keys belong to the card, not its provider source.
    let mut metadata = current.board["metadata"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    metadata.extend(patch.as_object().cloned().unwrap_or_default());
    let metadata = Value::Object(metadata);
    let changed = json_changed(current.board.get("metadata"), Some(&metadata));
    if changed {
        current.board = sqlx::query_scalar(
            "UPDATE factory_board_items b SET metadata = $3, revision = revision + 1, \
             updated_at = date_trunc('milliseconds', statement_timestamp()), \
             changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), \
               date_trunc('milliseconds', changed_at) + interval '1 millisecond') \
             WHERE org_id = $1 AND id = $2::uuid RETURNING to_jsonb(b)",
        )
        .bind(LOCAL)
        .bind(work_item)
        .bind(metadata)
        .fetch_one(&mut *tx)
        .await?;
    }
    let item = card_wire(&current.board, &work, &sources)?;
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
