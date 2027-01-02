use std::sync::Arc;

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use scarlett_runtime::integration_core::pull_request_contract::{
    is_open_pull_request_source, pull_request_source_number,
};
use serde_json::{Value, json};
use sqlx::{Acquire, PgConnection, PgPool, types::Json};

use super::feed_events::{Feed, bump_board_version};
use super::intake_registry::{RegistryError, review_placements_kept};
use super::projects::is_uuid;
use super::work_item_patch_source::json_changed;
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
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path((project, work_item))) = path else {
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
            tracing::error!("Native working pull request project lookup failed: {error}");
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
        Err(error) => {
            tracing::error!("Native working pull request update failed: {error}");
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
        "SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = $1 AND id = $2::uuid)",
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
    project: &str,
    work_item: &str,
    selection: Selection,
) -> Result<Decision, WriteError> {
    let mut conn = pool.acquire().await?;
    let Some(initial) = read_card(&mut conn, CARD, project, work_item).await? else {
        return Ok(Decision::NotFound);
    };
    let sources = read_sources(&mut conn, project, &initial.work_item_id).await?;
    let Some(source) = linked_source(&sources, selection.number) else {
        return Ok(Decision::NotLinked);
    };
    if sources
        .first()
        .is_some_and(|source| source["source_type"] == "pull-request")
    {
        return Ok(Decision::NotLinked);
    }
    if !is_open_pull_request_source(source) {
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
    if !linked_source(&sources, selection.number).is_some_and(is_open_pull_request_source) {
        return Ok(Decision::NotOpen);
    }
    let older_review = current.board["board"] == "review";
    let kept = older_review && review_placements_kept(&mut tx, LOCAL, project).await?;
    if older_review && !kept {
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
    let metadata = with_working_pr(&current.board["metadata"], selection.number);
    let changed = json_changed(current.board.get("metadata"), Some(&metadata));
    if changed {
        let board_kind = current.board["board"].as_str();
        let stages = &current.board["stages"];
        let stage_history = &current.board["stage_history"];
        current.board = sqlx::query_scalar(
            "UPDATE factory_board_items b SET metadata = $3, board = $4, stages = $5, \
             stage_history = $6, revision = revision + 1, \
             updated_at = date_trunc('milliseconds', statement_timestamp()), \
             changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), \
               date_trunc('milliseconds', changed_at) + interval '1 millisecond') \
             WHERE org_id = $1 AND id = $2::uuid AND factory_project_id = $7
             RETURNING to_jsonb(b)",
        )
        .bind(LOCAL)
        .bind(work_item)
        .bind(metadata)
        .bind(board_kind)
        .bind(stages)
        .bind(stage_history)
        .bind(project)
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
            && pull_request_source_number(source) == Some(number)
    })
}

async fn audit(pool: &PgPool, project: &str, item: &Value, headers: &axum::http::HeaderMap) {
    let event = super::audit_write::Event {
        org: LOCAL,
        actor: LOCAL,
        project,
        action: "factory.work_item.updated",
        targets: json!([{"type":"work_item","id":item.get("id"),"name":item.get("title")}]),
        metadata: json!({"fields":["metadata"]}),
    };
    if let Err(error) = super::audit_write::record(pool, event, headers).await {
        tracing::error!("Native working pull request audit failed: {error}");
    }
}

#[cfg(test)]
mod working_pr_pg_regression {
    use axum::Router;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request as HttpRequest, StatusCode, header};
    use replay_db_rs::{ReplayDb, ToolPaths};
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use std::error::Error;
    use std::time::Duration;
    use tokio::time::timeout;
    use tower::ServiceExt;

    const PROJECT: &str = "0a000000-0000-4000-8000-000000000001";
    const OTHER_PROJECT: &str = "0a000000-0000-4000-8000-000000000002";
    const MISSING_PROJECT: &str = "0a000000-0000-4000-8000-000000000099";
    const CARD: &str = "0c000000-0000-4000-8000-000000000001";
    const WORK_ITEM: &str = "0e000000-0000-4000-8000-000000000001";
    const OLDER_ONLY: &str = "0c000000-0000-4000-8000-000000000099";
    const INSTALLATION: &str = "0b000000-0000-4000-8000-000000000001";
    const CONNECTION: &str = "0d000000-0000-4000-8000-000000000001";
    const PROJECT_REPOSITORY: &str = "0f000000-0000-4000-8000-000000000001";
    const SCM_REPOSITORY: &str = "0e100000-0000-4000-8000-000000000001";
    const REPOSITORY_SLUG: &str = "acme/alpha";
    const REPOSITORY_EXTERNAL_ID: &str = "5001";
    const OPEN_PULL_REQUEST: i64 = 7;
    const CLOSED_PULL_REQUEST: i64 = 9;
    const UNLINKED_PULL_REQUEST: i64 = 42;

    async fn working_pr_fixture(db: &ReplayDb) -> Result<(Router, PgPool), Box<dyn Error>> {
        let mut storage =
            crate::units::agent_controller::test_support::storage_at(
                &db.url(),
            );
        storage.session_repository_registered = true;
        let pool = storage.pool.clone();
        let router = crate::units::test_app(storage);
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?)
            .await
            .map_err(|error| error.to_string())?;
        seed_working_pr_rows(&pool).await?;
        Ok((router, pool))
    }

    async fn seed_working_pr_rows(pool: &PgPool) -> Result<(), sqlx::Error> {
        for project in [PROJECT, OTHER_PROJECT] {
            sqlx::query(
                "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
                 VALUES ($1::uuid, 'local', 'local', 'Working PR regression', now(), now())",
            )
            .bind(project)
            .execute(pool)
            .await?;
        }
        sqlx::query(
            "INSERT INTO source_control_installations
             (id, integration_id, org_id, connected_by_user_id, external_id, provider_metadata, created_at)
             VALUES ($1::uuid, 'github', 'local', 'local', 'gh-inst-1', '{}', now())",
        )
        .bind(INSTALLATION)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO source_control_repositories
             (id, installation_id, external_id, slug, provider_metadata, created_at, updated_at)
             VALUES ($1::uuid, $2, $3, $4, '{}', now(), now())",
        )
        .bind(SCM_REPOSITORY)
        .bind(INSTALLATION)
        .bind(REPOSITORY_EXTERNAL_ID)
        .bind(REPOSITORY_SLUG)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_project_source_control_connections
             (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at)
             VALUES ($1::uuid, $2, 'github', $3, 'local', now())",
        )
        .bind(CONNECTION)
        .bind(PROJECT)
        .bind(INSTALLATION)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_project_repositories
             (id, connection_id, repository_id, created_at, updated_at)
             VALUES ($1::uuid, $2, $3, now(), now())",
        )
        .bind(PROJECT_REPOSITORY)
        .bind(CONNECTION)
        .bind(SCM_REPOSITORY)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_board_items
             (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions,
              metadata, revision, created_by, created_at, updated_at)
             VALUES ($1::uuid, 'local', $2, $3, 'work', '[\"todo\"]', '[]', '{}',
                     '{\"labels\":[\"regression\"]}', 1, 'local', now(), now())",
        )
        .bind(CARD)
        .bind(PROJECT)
        .bind(WORK_ITEM)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_work_items
             (id, org_id, factory_project_id, title, created_at, updated_at)
             VALUES ($1::uuid, 'local', $2, 'Working PR regression card', now(), now())",
        )
        .bind(WORK_ITEM)
        .bind(PROJECT)
        .execute(pool)
        .await?;
        let sources = [
            (
                "commit",
                "c0ffee",
                r#"{"githubRepositoryId":"5001"}"#,
                None,
                None,
                "2 minutes",
            ),
            (
                "pull-request",
                "pr-7",
                r#"{"githubPullRequestNumber":7,"state":"open"}"#,
                Some("open"),
                Some("attached"),
                "1 minute",
            ),
            (
                "pull-request",
                "pr-9",
                r#"{"githubPullRequestNumber":9,"state":"closed"}"#,
                Some("closed"),
                Some("attached"),
                "0 seconds",
            ),
        ];
        for (source_type, external_id, metadata, state, role, age) in sources {
            sqlx::query(
                "INSERT INTO factory_work_item_sources
                 (id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type,
                  external_id, labels, metadata, state, role, created_at, updated_at)
                 VALUES (gen_random_uuid(), 'local', $1, $2, 'github', 'github', $3,
                         $4, '[]', $5::jsonb, $6, $7, now() - $8::interval, now())",
            )
            .bind(PROJECT)
            .bind(WORK_ITEM)
            .bind(source_type)
            .bind(external_id)
            .bind(metadata)
            .bind(state)
            .bind(role)
            .bind(age)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    async fn send(
        router: &Router,
        method: Method,
        uri: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let project = uri.strip_prefix("/web/factory/projects/").and_then(|rest| rest.split_once('/')).ok_or("missing project in fixture route")?.0;
        let request = HttpRequest::builder()
            .method(method)
            .uri(uri)
            .header("x-scarlett-project", project)
            .header("origin", "http://localhost")
            .header(header::HOST, "localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))?;
        let response = router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 65_536).await?;
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    fn working_pr_uri(project: &str, card: &str) -> String {
        format!("/web/factory/projects/{project}/work-items/{card}/working-pull-request")
    }

    fn session_repository_uri(project: &str, card: &str) -> String {
        format!("/web/factory/projects/{project}/work-items/{card}/session-repository")
    }

    async fn board_row(pool: &PgPool) -> Result<(Option<i64>, i32), sqlx::Error> {
        sqlx::query_as(
            "SELECT (metadata ->> 'openPullRequestNumber')::bigint, revision \
             FROM factory_board_items WHERE id = $1::uuid",
        )
        .bind(CARD)
        .fetch_one(pool)
        .await
    }

    async fn replay_db() -> ReplayDb {
        ReplayDb::start(ToolPaths::from_path().expect("PostgreSQL replay tools"))
            .await
            .expect("replay database starts")
    }

    #[tokio::test]
    async fn session_repository_resolves_the_linked_repository() {
        let db = replay_db().await;
        let (router, _pool) = working_pr_fixture(&db).await.expect("working PR fixture");
        let (status, body) = send(
            &router,
            Method::GET,
            &session_repository_uri(PROJECT, CARD),
            json!({}),
        )
        .await
        .expect("session repository request");
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], "resolved");
        assert_eq!(body["projectRepositoryId"], PROJECT_REPOSITORY);
        assert_eq!(body["slug"], REPOSITORY_SLUG);
    }

    #[tokio::test]
    async fn session_repository_wrong_project_is_not_found() {
        let db = replay_db().await;
        let (router, _pool) = working_pr_fixture(&db).await.expect("working PR fixture");
        let (status, body) = send(
            &router,
            Method::GET,
            &session_repository_uri(OTHER_PROJECT, CARD),
            json!({}),
        )
        .await
        .expect("other project request");
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"], "Work item not found");

        let (status, body) = send(
            &router,
            Method::GET,
            &session_repository_uri(MISSING_PROJECT, CARD),
            json!({}),
        )
        .await
        .expect("missing project request");
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"], "Project not found");
    }

    #[tokio::test]
    async fn working_pull_request_selects_the_open_pr_and_persists_it() {
        let db = replay_db().await;
        let (router, pool) = working_pr_fixture(&db).await.expect("working PR fixture");
        let before: Value = sqlx::query_scalar(
            "SELECT jsonb_build_object(\
                'card', (SELECT to_jsonb(b) FROM factory_board_items b WHERE b.id = $1::uuid), \
                'versions', (SELECT COALESCE(jsonb_agg(to_jsonb(v) ORDER BY v.id), '[]'::jsonb) \
                    FROM factory_board_versions v WHERE v.factory_project_id = $2), \
                'audit', (SELECT COALESCE(jsonb_agg(to_jsonb(a) ORDER BY a.id), '[]'::jsonb) \
                    FROM audit_events a WHERE a.factory_project_id = $2))",
        )
        .bind(CARD)
        .bind(PROJECT)
        .fetch_one(&pool)
        .await
        .expect("pre-request state");
        for method in [Method::GET, Method::POST, Method::PATCH, Method::DELETE] {
            let (status, _) = send(
                &router,
                method,
                &working_pr_uri(PROJECT, CARD),
                json!({"pullRequest": OPEN_PULL_REQUEST, "expectedRevision": 1}),
            )
            .await
            .expect("unsupported working PR method");
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
        let after: Value = sqlx::query_scalar(
            "SELECT jsonb_build_object(\
                'card', (SELECT to_jsonb(b) FROM factory_board_items b WHERE b.id = $1::uuid), \
                'versions', (SELECT COALESCE(jsonb_agg(to_jsonb(v) ORDER BY v.id), '[]'::jsonb) \
                    FROM factory_board_versions v WHERE v.factory_project_id = $2), \
                'audit', (SELECT COALESCE(jsonb_agg(to_jsonb(a) ORDER BY a.id), '[]'::jsonb) \
                    FROM audit_events a WHERE a.factory_project_id = $2))",
        )
        .bind(CARD)
        .bind(PROJECT)
        .fetch_one(&pool)
        .await
        .expect("post-request state");
        assert_eq!(
            after, before,
            "unsupported methods changed working PR state"
        );
        let (status, body) = send(
            &router,
            Method::PUT,
            &working_pr_uri(PROJECT, CARD),
            json!({"pullRequest": OPEN_PULL_REQUEST, "expectedRevision": 1}),
        )
        .await
        .expect("working pull request update");
        assert_eq!(status, StatusCode::OK);
        let card = &body["workItem"];
        assert_eq!(card["id"], CARD);
        assert_eq!(card["metadata"]["openPullRequestNumber"], OPEN_PULL_REQUEST);
        assert_eq!(card["workItem"]["id"], WORK_ITEM);
        let sources = card["workItem"]["sources"]
            .as_array()
            .expect("sources array");
        let selected = sources
            .iter()
            .find(|source| {
                source["sourceType"] == "pull-request"
                    && source["metadata"]["githubPullRequestNumber"] == json!(OPEN_PULL_REQUEST)
            })
            .expect("selected pull request source");
        assert_eq!(selected["state"], "open");

        let (open_number, revision) = board_row(&pool).await.expect("board re-read");
        assert_eq!(open_number, Some(OPEN_PULL_REQUEST));
        assert_eq!(revision, 2);
        let head_sha: Option<Value> = sqlx::query_scalar(
            "SELECT metadata -> 'pullRequestHeadSha' FROM factory_board_items WHERE id = $1::uuid",
        )
        .bind(CARD)
        .fetch_one(&pool)
        .await
        .expect("head sha re-read");
        assert_eq!(head_sha, Some(Value::Null));

        let versions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM factory_board_versions \
             WHERE org_id = 'local' AND factory_project_id = $1",
        )
        .bind(PROJECT)
        .fetch_one(&pool)
        .await
        .expect("board version count");
        assert_eq!(versions, 1);

        let audits: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_events \
             WHERE org_id = 'local' AND action = 'factory.work_item.updated' \
               AND factory_project_id = $1",
        )
        .bind(PROJECT)
        .fetch_one(&pool)
        .await
        .expect("audit count");
        assert_eq!(audits, 1);
    }

    async fn select(
        router: &Router,
        project: &str,
        card: &str,
        number: i64,
        revision: i64,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        send(
            router,
            Method::PUT,
            &working_pr_uri(project, card),
            json!({"pullRequest": number, "expectedRevision": revision}),
        )
        .await
    }

    #[tokio::test]
    async fn working_pr_ignores_older_rows_and_keeps_preflight_error_order()
    -> Result<(), Box<dyn Error>> {
        let db = replay_db().await;
        let (router, pool) = working_pr_fixture(&db).await?;
        db.apply(
            "CREATE TABLE work_items (id uuid PRIMARY KEY, org_id text, factory_project_id text,
                board text, stages jsonb, external_source jsonb, metadata jsonb, updated_at timestamptz);
             INSERT INTO work_items VALUES ('0c000000-0000-4000-8000-000000000099', 'local',
                '0a000000-0000-4000-8000-000000000001', 'review', '[\"review\"]',
                '{\"type\":\"pull-request\",\"integrationId\":\"other\"}', '{\"number\":7,\"state\":\"open\"}', now());
             UPDATE factory_board_items SET board = 'review', stages = '[\"done\"]',
                stage_history = '[{\"stage\":\"review\"}]';",
        )
        .await?;
        let mut guard = pool.begin().await?;
        sqlx::query("LOCK TABLE work_items IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *guard)
            .await?;

        for (project, card, number, status, error) in [
            (
                MISSING_PROJECT,
                OLDER_ONLY,
                OPEN_PULL_REQUEST,
                StatusCode::NOT_FOUND,
                "Project not found",
            ),
            (
                OTHER_PROJECT,
                CARD,
                OPEN_PULL_REQUEST,
                StatusCode::NOT_FOUND,
                "Work item not found",
            ),
            (
                PROJECT,
                WORK_ITEM,
                OPEN_PULL_REQUEST,
                StatusCode::NOT_FOUND,
                "Work item not found",
            ),
            (
                PROJECT,
                OLDER_ONLY,
                OPEN_PULL_REQUEST,
                StatusCode::NOT_FOUND,
                "Work item not found",
            ),
            (
                PROJECT,
                CARD,
                UNLINKED_PULL_REQUEST,
                StatusCode::UNPROCESSABLE_ENTITY,
                "pull_request_not_linked",
            ),
            (
                PROJECT,
                CARD,
                CLOSED_PULL_REQUEST,
                StatusCode::UNPROCESSABLE_ENTITY,
                "pull_request_not_open",
            ),
            (
                PROJECT,
                CARD,
                OPEN_PULL_REQUEST,
                StatusCode::CONFLICT,
                "stale",
            ),
        ] {
            let (actual, payload) = timeout(
                Duration::from_secs(5),
                select(&router, project, card, number, 0),
            )
            .await??;
            assert_eq!((actual, payload["error"].as_str()), (status, Some(error)));
        }
        assert_eq!(board_row(&pool).await?, (None, 1));
        let (status, payload) = timeout(
            Duration::from_secs(5),
            select(&router, PROJECT, CARD, OPEN_PULL_REQUEST, 1),
        )
        .await??;
        assert_eq!(status, StatusCode::OK);
        let card = &payload["workItem"];
        assert_eq!(card["id"], CARD);
        assert_eq!(card["workItem"]["id"], WORK_ITEM);
        assert_eq!(card["board"], "work");
        assert_eq!(card["stages"], json!(["done"]));
        assert_eq!(card["stageHistory"][0]["stage"], "pr-review");
        assert_eq!(board_row(&pool).await?, (Some(OPEN_PULL_REQUEST), 2));
        let stored: (String, Value) = sqlx::query_as(
            "SELECT board, stage_history FROM factory_board_items WHERE id = $1::uuid",
        )
        .bind(CARD)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored, ("work".to_owned(), json!([{"stage":"pr-review"}])));
        guard.rollback().await?;
        let older_data: Value =
            sqlx::query_scalar("SELECT metadata FROM work_items WHERE id = $1::uuid")
                .bind(OLDER_ONLY)
                .fetch_one(&pool)
                .await?;
        assert_eq!(older_data, json!({"number": 7, "state": "open"}));
        Ok(())
    }

    #[tokio::test]
    async fn working_pr_keeps_a_native_open_review_placement() -> Result<(), Box<dyn Error>> {
        let db = replay_db().await;
        let (router, pool) = working_pr_fixture(&db).await?;
        sqlx::query("UPDATE factory_board_items SET board = 'review', stages = '[\"review\"]'")
            .execute(&pool)
            .await?;
        let (status, payload) = select(&router, PROJECT, CARD, OPEN_PULL_REQUEST, 1).await?;
        assert_eq!(status, StatusCode::OK);
        let card = &payload["workItem"];
        assert_eq!(card["board"], "review");
        assert_eq!(card["stages"], json!(["review"]));
        assert_eq!(board_row(&pool).await?, (Some(OPEN_PULL_REQUEST), 2));
        let stored: String =
            sqlx::query_scalar("SELECT board FROM factory_board_items WHERE id = $1::uuid")
                .bind(CARD)
                .fetch_one(&pool)
                .await?;
        assert_eq!(stored, "review");
        Ok(())
    }

    #[tokio::test]
    async fn working_pull_request_stale_revision_conflicts() {
        let db = replay_db().await;
        let (router, pool) = working_pr_fixture(&db).await.expect("working PR fixture");
        let first = send(
            &router,
            Method::PUT,
            &working_pr_uri(PROJECT, CARD),
            json!({"pullRequest": OPEN_PULL_REQUEST, "expectedRevision": 1}),
        )
        .await
        .expect("first working pull request update");
        assert_eq!(first.0, StatusCode::OK);

        let (status, body) = send(
            &router,
            Method::PUT,
            &working_pr_uri(PROJECT, CARD),
            json!({"pullRequest": OPEN_PULL_REQUEST, "expectedRevision": 1}),
        )
        .await
        .expect("stale working pull request update");
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "stale");

        let (_open_number, revision) = board_row(&pool).await.expect("board re-read");
        assert_eq!(revision, 2);
    }

    #[tokio::test]
    async fn working_pull_request_closed_pr_is_unprocessable() {
        let db = replay_db().await;
        let (router, pool) = working_pr_fixture(&db).await.expect("working PR fixture");
        let (status, body) = send(
            &router,
            Method::PUT,
            &working_pr_uri(PROJECT, CARD),
            json!({"pullRequest": CLOSED_PULL_REQUEST, "expectedRevision": 1}),
        )
        .await
        .expect("closed pull request update");
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"], "pull_request_not_open");
        assert_eq!(body["message"], "That pull request is closed.");

        let (open_number, revision) = board_row(&pool).await.expect("board re-read");
        assert_eq!(open_number, None);
        assert_eq!(revision, 1);
    }

    #[tokio::test]
    async fn working_pull_request_unlinked_number_is_unprocessable() {
        let db = replay_db().await;
        let (router, pool) = working_pr_fixture(&db).await.expect("working PR fixture");
        let (status, body) = send(
            &router,
            Method::PUT,
            &working_pr_uri(PROJECT, CARD),
            json!({"pullRequest": UNLINKED_PULL_REQUEST, "expectedRevision": 1}),
        )
        .await
        .expect("unlinked pull request update");
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"], "pull_request_not_linked");
        assert_eq!(
            body["message"],
            "That pull request is not linked to this card."
        );

        let (open_number, revision) = board_row(&pool).await.expect("board re-read");
        assert_eq!(open_number, None);
        assert_eq!(revision, 1);
    }
}
