//! Revision-checked removal of a stored custom board and its target intake routes.

use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::original::{self, Original};

use super::factory_audit_write::{self, Event};
use super::factory_intake_order_store::{forget_derived_order, lock_order};
use super::factory_intake_registry::bump_definition_version;
use super::factory_intake_rules::{DEFAULT_INTAKE_ROUTE_KEYS, project_not_found_body};
use super::factory_js_text::parse_expected_revision;
use super::factory_projects::is_uuid;
use super::{add_cors, factory_intake_bootstrap, native_json, query_pairs_lenient};

const WORK_KEY: &str = "work";
const WORK_DELETE_MESSAGE: &str =
    "Board \"work\" is defined in code and can't be deleted; reset it to its default instead.";

const PROJECT_EXISTS: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)";
const BOARD_REVISION: &str = "SELECT revision::bigint FROM factory_boards \
    WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3";

// BoardWrites.remove counts every work item on the target board before refusing occupied boards
// (board-writes.js:182-192, 244-257). The count is a plain count of board rows on the board.
const CENSUS: &str = "SELECT COUNT(*) FROM factory_board_items \
    WHERE org_id = $1 AND factory_project_id = $2 AND board = $3";
// Legacy dry-run serves work_items: Cards.findMany reads that table (cards.js:228) and the board
// is item.board ?? "work" (semantics.js:12). Custom keys match only the stored board value.
const LEGACY_CENSUS: &str = "SELECT COUNT(*) FROM work_items \
    WHERE org_id = $1 AND factory_project_id = $2 AND board = $3";
// Cards.findMany joins each board row to its work item and throws on the first orphan in
// created_at/id descending order (cards.js:57; base.js:1390), for any board in the project.
const FIRST_ORPHAN: &str = "SELECT b.id::text, b.work_item_id FROM factory_board_items b \
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND w.id IS NULL \
    ORDER BY b.created_at DESC, b.id DESC LIMIT 1";

// Even a stale revision would first seed missing defaults. Do not skip those writes.
const INTAKE_READY: &str = "SELECT EXISTS (SELECT 1 FROM factory_intake_route_locks \
    WHERE org_id = $1 AND factory_project_id = $2 AND jsonb_typeof(seeded_defaults::jsonb) = 'array' \
        AND seeded_defaults::jsonb ?& $3)";

struct Refusal {
    status: StatusCode,
    body: Value,
}

enum Preflight {
    Refuse(Refusal),
    Delegate,
    Ready(i64),
}

fn refuse(status: StatusCode, body: Value) -> Preflight {
    Preflight::Refuse(Refusal { status, body })
}

pub(super) async fn handle(
    pool: &PgPool,
    project: &str,
    key: &str,
    original: Original,
    request: Request,
) -> Response {
    let query = query_pairs_lenient(&request);
    let expected = query
        .iter()
        .find_map(|(key, value)| (key == "expectedRevision").then_some(value.as_ref()));
    let native = matches!(original, Original::Disabled);
    let legacy = std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run");
    let headers = request.headers();
    match preflight(pool, "local", project, key, expected, native, legacy).await {
        Ok(Preflight::Refuse(refusal)) => native_json(refusal.status, refusal.body, headers),
        Ok(Preflight::Ready(expected)) => match delete(pool, "local", project, key, expected).await
        {
            Ok(Ok(removed)) => {
                audit(pool, project, key, removed, headers).await;
                let mut response = StatusCode::NO_CONTENT.into_response();
                add_cors(headers, response.headers_mut());
                response
            }
            Ok(Err(refusal)) => native_json(refusal.status, refusal.body, headers),
            Err(error) => internal(error, headers),
        },
        Ok(Preflight::Delegate) => original::proxy(State(original), request).await,
        Err(error) if native => internal(error, headers),
        Err(error) => {
            eprintln!("Native board delete refusal fallback: {error}");
            original::proxy(State(original), request).await
        }
    }
}

/// The caller authenticates the local organization administrator before invoking this.
async fn preflight(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    board_key: &str,
    expected_revision: Option<&str>,
    native: bool,
    legacy: bool,
) -> Result<Preflight, sqlx::Error> {
    if !is_uuid(project_id) {
        return Ok(refuse(StatusCode::NOT_FOUND, project_not_found_body()));
    }
    // Boards are stored under the lowercase project id and the vendor matches the raw text,
    // so an uppercase id finds no board below and takes the missing-board refusal.
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let project_exists: bool = sqlx::query_scalar(PROJECT_EXISTS)
        .bind(org_id)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
    if !project_exists {
        return Ok(refuse(StatusCode::NOT_FOUND, project_not_found_body()));
    }
    if !valid_board_key(board_key) {
        return Ok(refuse(
            StatusCode::NOT_FOUND,
            json!({"error":"board_not_found"}),
        ));
    }
    // The retired Review board follows the same occupied-board refusal (board-writes.js:182-192).
    if board_key == WORK_KEY {
        return Ok(refuse(
            StatusCode::CONFLICT,
            json!({"error":"code_board","message":WORK_DELETE_MESSAGE}),
        ));
    }
    // The original stores the retired Review board as a code board (boards/board-writes.js);
    // deletion of that board definition is handled there, not by the stored-boards path.
    if board_key == "review" {
        return Ok(Preflight::Delegate);
    }
    let expected = match parse_expected_revision(expected_revision) {
        Ok(revision) => revision,
        Err(message) => {
            return Ok(refuse(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({"error":"invalid_request","message":message}),
            ));
        }
    };
    let Some(current): Option<i64> = sqlx::query_scalar(BOARD_REVISION)
        .bind(org_id)
        .bind(project_id)
        .bind(board_key)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(refuse(
            StatusCode::NOT_FOUND,
            json!({"error":"board_not_found","message":format!("Board \"{board_key}\" does not exist.")}),
        ));
    };
    // Split mode only: legacy dry-run has no board rows, so Cards.findMany cannot hit an orphan.
    let orphan: Option<(String, String)> = if legacy {
        None
    } else {
        sqlx::query_as(FIRST_ORPHAN)
            .bind(org_id)
            .bind(project_id)
            .fetch_optional(&mut *tx)
            .await?
    };
    if let Some((id, work_item)) = orphan {
        return Ok(refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"internal_error","message":format!("Board item {id} has no work item {work_item}.")}),
        ));
    }
    let census = if legacy { LEGACY_CENSUS } else { CENSUS };
    let cards: i64 = sqlx::query_scalar(census)
        .bind(org_id)
        .bind(project_id)
        .bind(board_key)
        .fetch_one(&mut *tx)
        .await?;
    if cards > 0 {
        return Ok(refuse(
            StatusCode::CONFLICT,
            json!({
                "error":"board_in_use",
                "message":format!("Board \"{board_key}\" still has cards; move or delete them first."),
                "cards":cards,
            }),
        ));
    }
    if native {
        return Ok(Preflight::Ready(expected));
    }
    if current == expected {
        return Ok(Preflight::Delegate);
    }
    let intake_ready: bool = sqlx::query_scalar(INTAKE_READY)
        .bind(org_id)
        .bind(project_id)
        .bind(DEFAULT_INTAKE_ROUTE_KEYS)
        .fetch_one(&mut *tx)
        .await?;
    // Unseeded defaults: delete() runs ensure() first, then refuses the stale revision.
    Ok(if intake_ready {
        Preflight::Refuse(stale(board_key, current, expected))
    } else {
        Preflight::Ready(expected)
    })
}

fn stale(key: &str, current: i64, expected: i64) -> Refusal {
    Refusal {
        status: StatusCode::CONFLICT,
        body: json!({
            "error":"revision_mismatch",
            "message":format!("Board \"{key}\" is at revision {current}, not {expected}; reload it and try again."),
        }),
    }
}

struct RemovedBoard {
    name: String,
    routes: Vec<(String, String)>,
}

async fn delete(
    pool: &PgPool,
    org: &str,
    project: &str,
    key: &str,
    expected: i64,
) -> Result<Result<RemovedBoard, Refusal>, sqlx::Error> {
    // The original commits any first-use intake defaults even when the revision is stale.
    factory_intake_bootstrap::ensure(pool, org, project).await?;
    let mut tx = pool.begin().await?;
    let Some((name, current)): Option<(String, i64)> = sqlx::query_as(
        "SELECT name, revision::bigint FROM factory_boards \
         WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3 FOR UPDATE",
    )
    .bind(org)
    .bind(project)
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Err(Refusal {
            status: StatusCode::NOT_FOUND,
            body: json!({"error":"board_not_found","message":format!("Board \"{key}\" does not exist in this project.")}),
        }));
    };
    if current != expected {
        return Ok(Err(stale(key, current, expected)));
    }
    lock_order(&mut tx, org, project).await?;
    sqlx::query_scalar::<_, String>(
        "DELETE FROM factory_boards WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3 RETURNING board_key",
    )
    .bind(org)
    .bind(project)
    .bind(key)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM factory_board_phases WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3")
        .bind(org).bind(project).bind(key).execute(&mut *tx).await?;
    let routes: Vec<(String, String)> = sqlx::query_as(
        "WITH removed AS (
            DELETE FROM factory_intake_routes
            WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3
            RETURNING id, name, position
         ) SELECT id::text, name FROM removed ORDER BY position",
    )
    .bind(org)
    .bind(project)
    .bind(key)
    .fetch_all(&mut *tx)
    .await?;
    if !routes.is_empty() {
        forget_derived_order(&mut tx, org, project).await?;
    }
    sqlx::query(
        "UPDATE factory_intake_route_locks SET intake_order = (
            SELECT COALESCE(jsonb_agg(value ORDER BY pos), '[]'::jsonb)
            FROM jsonb_array_elements(intake_order) WITH ORDINALITY AS entry(value, pos)
            WHERE value <> to_jsonb($3::text)
         ) WHERE org_id = $1 AND factory_project_id = $2 AND intake_order ? $3::text",
    )
    .bind(org)
    .bind(project)
    .bind(key)
    .execute(&mut *tx)
    .await?;
    bump_definition_version(&mut tx, org, project).await?;
    tx.commit().await?;
    Ok(Ok(RemovedBoard { name, routes }))
}

async fn audit(
    pool: &PgPool,
    project: &str,
    key: &str,
    removed: RemovedBoard,
    headers: &HeaderMap,
) {
    let board = Event {
        org: "local",
        actor: "local",
        project,
        action: "factory.board.deleted",
        targets: json!([{"type":"board","id":key,"name":removed.name}]),
        metadata: json!({}),
    };
    if let Err(error) = factory_audit_write::record(pool, board, headers).await {
        eprintln!("Native board delete audit failed: {error}");
    }
    for (id, name) in removed.routes {
        let rule = Event {
            org: "local",
            actor: "local",
            project,
            action: "factory.intake_route.deleted",
            targets: json!([{"type":"intake_route","id":id,"name":name}]),
            metadata: json!({"boardKey":key,"cause":"board_deleted"}),
        };
        if let Err(error) = factory_audit_write::record(pool, rule, headers).await {
            eprintln!("Native board delete intake audit failed: {error}");
        }
    }
}

fn internal(error: sqlx::Error, headers: &HeaderMap) -> Response {
    eprintln!("Native board delete failed: {error}");
    let message = match error.as_database_error() {
        Some(error) => std::borrow::Cow::Borrowed(error.message()),
        None => std::borrow::Cow::Owned(error.to_string()),
    };
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"internal_error","message":message}),
        headers,
    )
}

/// The vendor's `z.string().min(1).max(128)`, which counts UTF-16 code units.
fn valid_board_key(key: &str) -> bool {
    (1..=128).contains(&key.encode_utf16().count())
}
