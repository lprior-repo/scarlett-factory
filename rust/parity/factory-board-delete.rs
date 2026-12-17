use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::original::Original;

use super::factory_audit_write::{self, Event};
use super::factory_intake_order_store::{forget_derived_order, lock_order};
use super::factory_intake_registry::bump_definition_version;
use super::factory_intake_rules::project_not_found_body;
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

const CENSUS: &str = "SELECT COUNT(*) FROM factory_board_items \
    WHERE org_id = $1 AND factory_project_id = $2 AND board = $3";
const FIRST_ORPHAN: &str = "SELECT b.id::text, b.work_item_id FROM factory_board_items b \
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND w.id IS NULL \
    ORDER BY b.created_at DESC, b.id DESC LIMIT 1";

struct Refusal {
    status: StatusCode,
    body: Value,
}

enum Preflight {
    Refuse(Refusal),
    Ready(i64),
}

fn refuse(status: StatusCode, body: Value) -> Preflight {
    Preflight::Refuse(Refusal { status, body })
}

pub(super) async fn handle(
    pool: &PgPool,
    project: &str,
    key: &str,
    _original: Original,
    request: Request,
) -> Response {
    let query = query_pairs_lenient(&request);
    let expected = query
        .iter()
        .find_map(|(key, value)| (key == "expectedRevision").then_some(value.as_ref()));
    let headers = request.headers();
    match preflight(pool, "local", project, key, expected).await {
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
        Err(error) => internal(error, headers),
    }
}

async fn preflight(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    board_key: &str,
    expected_revision: Option<&str>,
) -> Result<Preflight, sqlx::Error> {
    if !is_uuid(project_id) {
        return Ok(refuse(StatusCode::NOT_FOUND, project_not_found_body()));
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
    let Some(_current): Option<i64> = sqlx::query_scalar(BOARD_REVISION)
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
    let orphan: Option<(String, String)> = sqlx::query_as(FIRST_ORPHAN)
        .bind(org_id)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;
    if let Some((id, work_item)) = orphan {
        return Ok(refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"internal_error","message":format!("Board item {id} has no work item {work_item}.")}),
        ));
    }
    let cards: i64 = sqlx::query_scalar(CENSUS)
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
    Ok(Preflight::Ready(expected))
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

fn valid_board_key(key: &str) -> bool {
    (1..=128).contains(&key.encode_utf16().count())
}
#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Method;
    use crate::fresh_schema::ensure_public_schema;
    use crate::units::factory_mastra_api_agent_controller::test_support::storage_at;
    use replay_db_rs::{ReplayDb, ToolPaths};

    const D_OCCUPIED: &str = "a1000000-0000-4000-8000-000000000001";
    const D_LEGACY: &str = "a1000000-0000-4000-8000-000000000002";
    const D_ORPHAN: &str = "a1000000-0000-4000-8000-000000000003";
    const D_STALE: &str = "a1000000-0000-4000-8000-000000000004";

    const FIXTURE: &str = "
        CREATE TABLE work_items (
            id uuid PRIMARY KEY,
            org_id text NOT NULL,
            factory_project_id uuid NOT NULL,
            board text,
            stages json NOT NULL DEFAULT '[]'::json,
            stage_history json NOT NULL DEFAULT '[]'::json,
            sessions json NOT NULL DEFAULT '{}'::json,
            created_by text NOT NULL DEFAULT 'owner',
            created_at timestamptz NOT NULL DEFAULT now(),
            updated_at timestamptz NOT NULL DEFAULT now()
        );
        INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES
            ('a1000000-0000-4000-8000-000000000001', 'local', 'owner', 'Occupied board', '2026-02-01', '2026-02-01'),
            ('a1000000-0000-4000-8000-000000000002', 'local', 'owner', 'Legacy board', '2026-02-01', '2026-02-01'),
            ('a1000000-0000-4000-8000-000000000003', 'local', 'owner', 'Orphan board', '2026-02-01', '2026-02-01'),
            ('a1000000-0000-4000-8000-000000000004', 'local', 'owner', 'Stale board', '2026-02-01', '2026-02-01');
        INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, description, position, revision, created_by, created_at, updated_by, updated_at) VALUES
            ('c1000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001', 'custom-canonical', 'Canonical', NULL, 0, 1, 'owner', '2026-02-01', 'owner', '2026-02-01'),
            ('c1000000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000002', 'custom-legacy', 'Legacy', NULL, 0, 1, 'owner', '2026-02-01', 'owner', '2026-02-01'),
            ('c1000000-0000-4000-8000-000000000003', 'local', 'a1000000-0000-4000-8000-000000000003', 'custom-orphan', 'Orphan', NULL, 0, 1, 'owner', '2026-02-01', 'owner', '2026-02-01'),
            ('c1000000-0000-4000-8000-000000000004', 'local', 'a1000000-0000-4000-8000-000000000004', 'custom-empty', 'Empty', NULL, 0, 3, 'owner', '2026-02-01', 'owner', '2026-02-01');
        INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, description, kind, runner, next_phases, auto_start, auto_start_when, exit_tool, tools, outcomes) VALUES
            ('d1000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000004', 'custom-empty', 'intake', 0, 'Intake', NULL, 'resting', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('d1000000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000004', 'custom-empty', 'done', 1, 'Done', NULL, 'terminal', NULL, NULL, false, NULL, NULL, NULL, NULL);
        INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) VALUES
            ('b2000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001', 'Canonical card', '2026-02-01', '2026-02-01');
        INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, created_by, created_at, updated_at) VALUES
            ('e1000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001', 'b2000000-0000-4000-8000-000000000001', 'custom-canonical', '[\"open\"]', '[]', '{}', 'owner', '2026-02-01', '2026-02-01'),
            ('e1000000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000003', 'b2000000-0000-4000-8000-000000000009', 'custom-orphan', '[\"open\"]', '[]', '{}', 'owner', '2026-02-01', '2026-02-01');
        INSERT INTO work_items (id, org_id, factory_project_id, board, stages, stage_history, sessions, created_by, created_at, updated_at) VALUES
            ('f1000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000002', 'custom-legacy', '[\"open\"]', '[]', '{}', 'owner', '2026-02-01', '2026-02-01');
    ";

    static DB: tokio::sync::OnceCell<ReplayDb> = tokio::sync::OnceCell::const_new();

    async fn fixture() -> &'static ReplayDb {
        DB.get_or_init(|| async {
            let tools = match ToolPaths::from_path() {
                Ok(tools) => tools,
                Err(error) => unreachable!("tool paths failed: {error:?}"),
            };
            let db = match ReplayDb::start(tools).await {
                Ok(db) => db,
                Err(error) => unreachable!("replay database failed to start: {error:?}"),
            };
            let pool = storage_at(&db.url()).pool;
            let mut conn = match pool.acquire().await {
                Ok(conn) => conn,
                Err(error) => unreachable!("pool acquire failed: {error:?}"),
            };
            if let Err(error) = ensure_public_schema(&mut *conn).await {
                unreachable!("schema initialization failed: {error:?}");
            }
            if let Err(error) = db.apply(FIXTURE).await {
                unreachable!("fixture apply failed: {error:?}");
            }
            db
        })
        .await
    }

    fn request(project: &str, key: &str, revision: &str) -> Request {
        let uri = format!("/web/factory/projects/{project}/boards/{key}?expectedRevision={revision}");
        match Request::builder()
            .method(Method::DELETE)
            .uri(uri)
            .header("host", "localhost")
            .body(Body::empty())
        {
            Ok(request) => request,
            Err(error) => unreachable!("request build failed: {error:?}"),
        }
    }

    async fn parts(response: Response) -> (StatusCode, Value) {
        let status = response.status();
        let bytes = match to_bytes(response.into_body(), 65_536).await {
            Ok(bytes) => bytes,
            Err(error) => unreachable!("body read failed: {error:?}"),
        };
        if bytes.is_empty() {
            return (status, Value::Null);
        }
        let body = match serde_json::from_slice(&bytes) {
            Ok(body) => body,
            Err(error) => unreachable!("body decode failed: {error:?}"),
        };
        (status, body)
    }

    async fn count(pool: &PgPool, sql: &str, project: &str) -> i64 {
        match sqlx::query_scalar::<_, i64>(sql)
            .bind(project)
            .fetch_one(pool)
            .await
        {
            Ok(value) => value,
            Err(error) => unreachable!("count failed: {error:?}"),
        }
    }

    #[tokio::test]
    async fn occupied_board_delete_is_refused_by_canonical_census() {
        let db = fixture().await;
        let pool = storage_at(&db.url()).pool;
        let response = super::handle(
            &pool,
            D_OCCUPIED,
            "custom-canonical",
            Original::Disabled,
            request(D_OCCUPIED, "custom-canonical", "1"),
        )
        .await;
        let (status, body) = parts(response).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], json!("board_in_use"));
        assert_eq!(body["cards"], json!(1));
    }

    #[tokio::test]
    async fn legacy_only_cards_do_not_block_delete() {
        let db = fixture().await;
        let pool = storage_at(&db.url()).pool;
        let response = super::handle(
            &pool,
            D_LEGACY,
            "custom-legacy",
            Original::Disabled,
            request(D_LEGACY, "custom-legacy", "1"),
        )
        .await;
        let (status, body) = parts(response).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(body, Value::Null);
        let boards = count(
            &pool,
            "SELECT COUNT(*) FROM factory_boards WHERE org_id = 'local' AND factory_project_id = $1 AND board_key = 'custom-legacy'",
            D_LEGACY,
        )
        .await;
        assert_eq!(boards, 0);
        let audited = count(
            &pool,
            "SELECT COUNT(*) FROM audit_events WHERE org_id = 'local' AND factory_project_id = $1 AND action = 'factory.board.deleted'",
            D_LEGACY,
        )
        .await;
        assert_eq!(audited, 1);
    }

    #[tokio::test]
    async fn orphan_board_item_blocks_delete_with_internal_error() {
        let db = fixture().await;
        let pool = storage_at(&db.url()).pool;
        let response = super::handle(
            &pool,
            D_ORPHAN,
            "custom-orphan",
            Original::Disabled,
            request(D_ORPHAN, "custom-orphan", "1"),
        )
        .await;
        let (status, body) = parts(response).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["error"], json!("internal_error"));
        assert!(body["message"]
            .as_str()
            .is_some_and(|message| message.contains("has no work item")));
    }

    #[tokio::test]
    async fn stale_revision_is_refused_and_correct_revision_cascades() {
        let db = fixture().await;
        let pool = storage_at(&db.url()).pool;
        let (status, body) = parts(
            super::handle(
                &pool,
                D_STALE,
                "custom-empty",
                Original::Disabled,
                request(D_STALE, "custom-empty", "2"),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], json!("revision_mismatch"));
        assert_eq!(
            body["message"].as_str(),
            Some("Board \"custom-empty\" is at revision 3, not 2; reload it and try again.")
        );

        let (status, _) = parts(
            super::handle(
                &pool,
                D_STALE,
                "custom-empty",
                Original::Disabled,
                request(D_STALE, "custom-empty", "3"),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let boards = count(
            &pool,
            "SELECT COUNT(*) FROM factory_boards WHERE org_id = 'local' AND factory_project_id = $1 AND board_key = 'custom-empty'",
            D_STALE,
        )
        .await;
        assert_eq!(boards, 0);
        let phases = count(
            &pool,
            "SELECT COUNT(*) FROM factory_board_phases WHERE org_id = 'local' AND factory_project_id = $1 AND board_key = 'custom-empty'",
            D_STALE,
        )
        .await;
        assert_eq!(phases, 0);
        let versions = count(
            &pool,
            "SELECT COUNT(*) FROM factory_board_definition_versions WHERE org_id = 'local' AND factory_project_id = $1",
            D_STALE,
        )
        .await;
        assert!(versions >= 1);
        let audited = count(
            &pool,
            "SELECT COUNT(*) FROM audit_events WHERE org_id = 'local' AND factory_project_id = $1 AND action = 'factory.board.deleted'",
            D_STALE,
        )
        .await;
        assert_eq!(audited, 1);
    }
}
