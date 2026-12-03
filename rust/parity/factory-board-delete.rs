//! Read-only refusals for revision-checked board removal in the quiescent lab.
//! Successful deletes stay with the service that owns the compiled board cache and audits.

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_intake_rules::{DEFAULT_INTAKE_ROUTE_KEYS, project_not_found_body};
use super::factory_js_text::parse_expected_revision;
use super::factory_metrics_storage::split_migration_pending_on;
use super::factory_projects::is_uuid;

const WORK_KEY: &str = "work";
const REVIEW_KEY: &str = "review";
const WORK_DELETE_MESSAGE: &str =
    "Board \"work\" is defined in code and can't be deleted; reset it to its default instead.";

const PROJECT_EXISTS: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)";
const BOARD_REVISION: &str = "SELECT revision::bigint FROM factory_boards \
    WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3";

// Occupancy first assembles the whole collection, which can throw on an orphan.
const CENSUS: &str = "SELECT COUNT(*) FILTER (WHERE b.board = $3), \
    COALESCE(bool_or(w.id IS NULL OR b.board = 'review'), false) \
    FROM factory_board_items b LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2";

// Even a stale revision would first seed missing defaults. Do not skip those writes.
const INTAKE_READY: &str = "SELECT EXISTS (SELECT 1 FROM factory_intake_route_locks \
    WHERE org_id = $1 AND factory_project_id = $2 AND jsonb_typeof(seeded_defaults::jsonb) = 'array' \
        AND seeded_defaults::jsonb ?& $3)";

pub(super) struct Refusal {
    pub status: StatusCode,
    pub body: Value,
}

fn refuse(status: StatusCode, body: Value) -> Option<Refusal> {
    Some(Refusal { status, body })
}

/// The caller authenticates the local organization administrator before invoking this.
pub(super) async fn refusal(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    board_key: &str,
    expected_revision: Option<&str>,
) -> Result<Option<Refusal>, sqlx::Error> {
    if !is_uuid(project_id) {
        return Ok(refuse(StatusCode::NOT_FOUND, project_not_found_body()));
    }
    if project_id.bytes().any(|byte| byte.is_ascii_uppercase()) {
        // The project lookup uses UUID, but the vendor scopes the board by the raw text.
        return Ok(None);
    }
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
    if board_key == REVIEW_KEY {
        return Ok(None);
    }
    if board_key == WORK_KEY {
        return Ok(refuse(
            StatusCode::CONFLICT,
            json!({"error":"code_board","message":WORK_DELETE_MESSAGE}),
        ));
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
    if split_migration_pending_on(&mut tx, org_id, project_id).await? {
        return Ok(None);
    }
    let (cards, unsupported): (i64, bool) = sqlx::query_as(CENSUS)
        .bind(org_id)
        .bind(project_id)
        .bind(board_key)
        .fetch_one(&mut *tx)
        .await?;
    if unsupported {
        return Ok(None);
    }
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
    if current == expected {
        return Ok(None);
    }
    let intake_ready: bool = sqlx::query_scalar(INTAKE_READY)
        .bind(org_id)
        .bind(project_id)
        .bind(DEFAULT_INTAKE_ROUTE_KEYS)
        .fetch_one(&mut *tx)
        .await?;
    Ok(intake_ready.then(|| Refusal {
        status: StatusCode::CONFLICT,
        body: json!({
            "error":"revision_mismatch",
            "message":format!("Board \"{board_key}\" is at revision {current}, not {expected}; reload it and try again."),
        }),
    }))
}

/// The vendor's `z.string().min(1).max(128)`, which counts UTF-16 code units.
fn valid_board_key(key: &str) -> bool {
    (1..=128).contains(&key.encode_utf16().count())
}
