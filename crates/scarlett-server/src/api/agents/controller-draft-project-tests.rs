use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

use super::super::test_support::storage_at;
use super::Registry;
use crate::units::{DispatchRuntime, Original, router};

const FIRST: &str = "5c000000-0000-4000-8000-0000000000c1";
const BARE: &str = "5c000000-0000-4000-8000-0000000000c2";
const FOREIGN: &str = "5c000000-0000-4000-8000-0000000000c3";
const SECOND: &str = "5c000000-0000-4000-8000-0000000000c4";
const FIRST_REPO: &str = "5c000000-0000-4000-8000-0000000000e1";
const SECOND_REPO: &str = "5c000000-0000-4000-8000-0000000000e3";

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
struct Association {
    factory_project_id: String,
    project_repository_id: String,
    org_id: String,
    user_id: String,
    branch: String,
    base_branch: String,
}

struct Mounted {
    app: Router,
    pool: PgPool,
    registry: Arc<Registry>,
    _stop: watch::Sender<bool>,
    _db: ReplayDb,
}

impl Mounted {
    async fn start() -> TestResult<Self> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let mut storage = storage_at(&db.url());
        storage.integrations = &["github"];
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        db.apply(include_str!(
            "../../../tests/fixtures/sql/controller-draft-project-fixtures.sql"
        ))
        .await?;
        let pool = storage.pool.clone();
        let (stop, shutdown) = watch::channel(false);
        let runtime = DispatchRuntime::new(pool.clone(), shutdown);
        let registry = runtime.registry.clone();
        let app = router(
            storage,
            Arc::default(),
            Arc::new(Notify::new()),
            Original::Disabled,
            runtime,
        );
        Ok(Self {
            app,
            pool,
            registry,
            _stop: stop,
            _db: db,
        })
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Body,
    ) -> TestResult<(StatusCode, Value)> {
        self.request_in_project(method, path, body, FIRST).await
    }

    async fn request_in_project(
        &self,
        method: Method,
        path: &str,
        body: Body,
        project: &str,
    ) -> TestResult<(StatusCode, Value)> {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .extension(crate::connection_metadata::loopback())
                    .method(method)
                    .uri(path)
                    .header(header::HOST, "localhost")
                    .header(header::ORIGIN, "http://localhost")
                    .header("x-scarlett-project", project)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(body)?,
            )
            .await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 64 * 1024).await?;
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    async fn create(
        &self,
        session: &str,
        thread: &str,
        project: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        let selected = match project.as_ref().and_then(Value::as_str) {
            Some(SECOND) => SECOND,
            _ => FIRST,
        };
        let mut body = json!({"sessionId":session,"threadId":thread,"resourceId":"local"});
        if let Some(project) = project {
            body["factoryProjectId"] = project;
        }
        self.request_in_project(
            Method::POST,
            "/api/agent-controller/code/sessions",
            Body::from(body.to_string()),
            selected,
        )
        .await
    }

    async fn thread_resource(&self, thread: &str) -> sqlx::Result<Option<String>> {
        sqlx::query_scalar(r#"SELECT "resourceId" FROM scarlett_threads WHERE id = $1"#)
            .bind(thread)
            .fetch_optional(&self.pool)
            .await
    }

    async fn association(&self, session: &str) -> sqlx::Result<Option<Association>> {
        sqlx::query_as(
            "SELECT factory_project_id, project_repository_id, org_id, user_id, branch, base_branch
             FROM source_control_sessions WHERE session_id = $1",
        )
        .bind(session)
        .fetch_optional(&self.pool)
        .await
    }

    async fn assert_rejected(
        &self,
        session: &str,
        thread: &str,
        project: Value,
        expected: StatusCode,
    ) -> TestResult {
        assert_eq!(self.thread_resource(thread).await?, None);
        let before = self.association(session).await?;
        let association_count = self.association_count().await?;
        let thread_count = self.thread_count().await?;
        let live_resource = self.registry.resource_for(session).await;
        let live_thread = self.registry.thread_for(session).await;
        let (status, body) = self.create(session, thread, Some(project)).await?;
        assert_eq!(status, expected, "{body}");
        assert_eq!(self.thread_resource(thread).await?, None);
        assert_eq!(self.association(session).await?, before);
        assert_eq!(self.association_count().await?, association_count);
        assert_eq!(self.thread_count().await?, thread_count);
        assert_eq!(self.registry.resource_for(session).await, live_resource);
        assert_eq!(self.registry.thread_for(session).await, live_thread);
        Ok(())
    }

    async fn association_count(&self) -> sqlx::Result<i64> {
        sqlx::query_scalar("SELECT count(*) FROM source_control_sessions")
            .fetch_one(&self.pool)
            .await
    }

    async fn thread_count(&self) -> sqlx::Result<i64> {
        sqlx::query_scalar("SELECT count(*) FROM scarlett_threads")
            .fetch_one(&self.pool)
            .await
    }

    async fn project_rows(&self, project: &str) -> TestResult<Value> {
        let path = format!("/web/factory/projects/{project}/session-rows");
        let (status, rows) = self
            .request_in_project(Method::GET, &path, Body::empty(), project)
            .await?;
        assert_eq!(status, StatusCode::OK, "{rows}");
        Ok(rows)
    }
}

#[tokio::test]
async fn card_draft_requires_a_work_item_in_the_selected_project() -> TestResult {
    let mounted = Mounted::start().await?;
    let card = "5c000000-0000-4000-8000-000000000101";
    sqlx::query("INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) VALUES ($1::uuid, 'local', $2, 'Draft card', now(), now())")
        .bind(card)
        .bind(FIRST)
        .execute(&mounted.pool)
        .await?;
    for (project, expected) in [
        (SECOND, StatusCode::NOT_FOUND),
        (FIRST, StatusCode::OK),
        (FIRST, StatusCode::OK),
    ] {
        let body = json!({"sessionId":"draft-card","threadId":"draft-card","resourceId":"local",
            "factoryProjectId":project,"factoryWorkItemId":card});
        let (status, response) = mounted
            .request_in_project(
                Method::POST,
                "/api/agent-controller/code/sessions",
                Body::from(body.to_string()),
                project,
            )
            .await?;
        assert_eq!(status, expected, "{response}");
        let stored: Option<String> = sqlx::query_scalar(
            "SELECT metadata->>'factoryWorkItemId' FROM scarlett_threads WHERE id='draft-card'",
        )
        .fetch_optional(&mounted.pool)
        .await?;
        assert_eq!(stored.as_deref(), expected.is_success().then_some(card));
    }
    Ok(())
}
#[tokio::test]
async fn project_sidebar_reads_sessions_with_malformed_card_placements() -> TestResult {
    let mounted = Mounted::start().await?;
    let linked = "5c000000-0000-4000-8000-000000000102";
    let malformed = "5c000000-0000-4000-8000-000000000103";
    for (work, id, sessions) in [
        (
            "5c000000-0000-4000-8000-000000000101",
            linked,
            json!({"work":{"sessionId":"existing-project-session","threadId":"canonical-thread"}}),
        ),
        (
            "5c000000-0000-4000-8000-000000000104",
            malformed,
            json!({"planning":"untyped-thread","review":null}),
        ),
    ] {
        sqlx::query("INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) VALUES ($1::uuid, 'local', $2, 'Visible board session', now(), now())")
            .bind(work)
            .bind(FIRST)
            .execute(&mounted.pool)
            .await?;
        sqlx::query("INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, created_by, created_at, updated_at) VALUES ($1::uuid, 'local', $2, $3::uuid, 'work', '[\"planning\"]', '[]', $4, 'local', now(), now())")
            .bind(id)
            .bind(FIRST)
            .bind(work)
            .bind(sessions)
            .execute(&mounted.pool)
            .await?;
    }
    let rows = mounted.project_rows(FIRST).await?;
    let row = rows["groups"]
        .as_array()
        .expect("groups")
        .iter()
        .filter_map(|group| group["rows"].as_array())
        .flatten()
        .find(|row| row["session"]["sessionId"] == "existing-project-session")
        .expect("visible sidebar session");
    assert_eq!(row["card"]["id"], linked);
    assert_eq!(row["threadId"], "canonical-thread");
    let path = format!("/web/factory/projects/{FIRST}/session-activity");
    let (status, activity) = mounted.request(Method::GET, &path, Body::empty()).await?;
    assert_eq!(status, StatusCode::OK, "{activity}");
    assert_eq!(activity["cards"]["working"], 0);
    Ok(())
}

fn repository_in_rows<'a>(snapshot: &'a Value, session: &str) -> Option<&'a str> {
    snapshot["groups"]
        .as_array()?
        .iter()
        .filter_map(|group| group["rows"].as_array())
        .flatten()
        .map(|row| &row["session"])
        .find(|row| row["sessionId"] == session)?["projectRepositoryId"]
        .as_str()
}

#[tokio::test]
async fn creates_new_threads_with_account_resource_and_per_project_repositories() -> TestResult {
    let mounted = Mounted::start().await?;
    let count = mounted.association_count().await?;
    let thread_count = mounted.thread_count().await?;
    for (session, project, repo, base_branch) in [
        ("draft-project-first", FIRST, FIRST_REPO, "release/stable"),
        ("draft-project-second", SECOND, SECOND_REPO, "develop"),
    ] {
        assert_eq!(mounted.thread_resource(session).await?, None);
        assert_eq!(mounted.association(session).await?, None);
        let expected = json!({"controllerId":"code","sessionId":session,"threadId":session,"resourceId":"local"});
        for _ in 0..2 {
            let (status, body) = mounted
                .create(session, session, Some(json!(project)))
                .await?;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body, expected);
        }
        assert_eq!(
            mounted.thread_resource(session).await?.as_deref(),
            Some("local")
        );
        assert_eq!(
            mounted.registry.resource_for(session).await.as_deref(),
            Some("local")
        );
        assert_eq!(
            mounted.association(session).await?,
            Some(Association {
                factory_project_id: project.to_owned(),
                project_repository_id: repo.to_owned(),
                org_id: "local".to_owned(),
                user_id: "local".to_owned(),
                branch: format!("user/session-{session}"),
                base_branch: base_branch.to_owned(),
            })
        );
    }
    assert_eq!(mounted.association_count().await?, count + 2);
    assert_eq!(mounted.thread_count().await?, thread_count + 2);
    let first = mounted.project_rows(FIRST).await?;
    let second = mounted.project_rows(SECOND).await?;
    assert_eq!(
        repository_in_rows(&first, "draft-project-first"),
        Some(FIRST_REPO)
    );
    assert_eq!(repository_in_rows(&first, "draft-project-second"), None);
    assert_eq!(repository_in_rows(&second, "draft-project-first"), None);
    assert_eq!(
        repository_in_rows(&second, "draft-project-second"),
        Some(SECOND_REPO)
    );
    Ok(())
}

#[tokio::test]
async fn omitted_project_creates_only_the_thread() -> TestResult {
    let mounted = Mounted::start().await?;
    let session = "draft-project-omitted";
    assert_eq!(mounted.thread_resource(session).await?, None);
    let count = mounted.association_count().await?;
    let (status, body) = mounted.create(session, session, None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        mounted.thread_resource(session).await?.as_deref(),
        Some("local")
    );
    assert_eq!(mounted.association_count().await?, count);
    Ok(())
}

#[tokio::test]
async fn scoped_personal_creation_refuses_foreign_project_and_private_owner() -> TestResult {
    let mounted = Mounted::start().await?;
    let session = "scoped-personal-session";
    let (status, created) = mounted.create(session, session, None).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let foreign = json!({"sessionId":session,"threadId":"foreign-thread","resourceId":"local"});
    let (status, denied) = mounted.request_in_project(Method::POST,
        "/api/agent-controller/code/sessions", Body::from(foreign.to_string()), SECOND).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{denied}");
    assert_eq!(denied, json!({"error":"Session not found"}));
    assert_eq!(mounted.thread_resource("foreign-thread").await?, None);
    sqlx::query("UPDATE source_control_sessions SET visibility='private', user_id='other-user' WHERE session_id='existing-project-session'")
        .execute(&mounted.pool).await?;
    let (status, denied) = mounted.create("existing-project-session", "private-thread", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{denied}");
    assert_eq!(denied, json!({"error":"Session not found"}));
    assert_eq!(mounted.thread_resource("private-thread").await?, None);
    let (status, overview) = mounted.request(Method::GET, &format!("/api/agent-controller/code/sessions/{session}"), Body::empty()).await?;
    assert_eq!(status, StatusCode::OK, "{overview}");
    assert_eq!(overview["threadId"], session);
    Ok(())
}

#[tokio::test]
async fn rejects_unavailable_projects_without_committing_either_row() -> TestResult {
    let mounted = Mounted::start().await?;
    for (session, project) in [
        ("draft-project-bare", BARE),
        ("draft-project-foreign", FOREIGN),
        (
            "draft-project-unknown",
            "5c000000-0000-4000-8000-0000000000c5",
        ),
        ("draft-project-malformed", "not-a-uuid"),
    ] {
        mounted
            .assert_rejected(session, session, json!(project), StatusCode::NOT_FOUND)
            .await?;
    }
    sqlx::query(
        "UPDATE factory_project_repositories SET in_environment = false WHERE id::text = $1",
    )
    .bind(SECOND_REPO)
    .execute(&mounted.pool)
    .await?;
    let excluded = "draft-project-excluded";
    mounted
        .assert_rejected(excluded, excluded, json!(SECOND), StatusCode::NOT_FOUND)
        .await?;
    let bad_type = "draft-project-bad-type";
    mounted
        .assert_rejected(bad_type, bad_type, json!(42), StatusCode::BAD_REQUEST)
        .await?;
    let bad_session = "invalid draft branch";
    mounted
        .assert_rejected(
            bad_session,
            bad_session,
            json!(FIRST),
            StatusCode::BAD_REQUEST,
        )
        .await
}

#[tokio::test]
async fn rejects_session_and_branch_conflicts_without_committing_a_thread() -> TestResult {
    let mounted = Mounted::start().await?;
    let existing = "existing-project-session";
    mounted
        .assert_rejected(
            existing,
            "draft-new-for-conflict",
            json!(SECOND),
            StatusCode::NOT_FOUND,
        )
        .await?;

    let (status, body) = mounted
        .create(existing, "live-workspace-thread", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        mounted.registry.thread_for(existing).await.as_deref(),
        Some("live-workspace-thread")
    );
    mounted
        .assert_rejected(
            existing,
            "draft-no-live-rebind",
            json!(SECOND),
            StatusCode::NOT_FOUND,
        )
        .await?;

    let conflicting = "draft-conflicting-branch";
    sqlx::query("UPDATE source_control_sessions SET branch = $1 WHERE session_id = $2")
        .bind("user/session-draft-conflicting-branch")
        .bind(existing)
        .execute(&mounted.pool)
        .await?;
    let existing_association = mounted.association(existing).await?;
    mounted
        .assert_rejected(conflicting, conflicting, json!(FIRST), StatusCode::CONFLICT)
        .await?;
    assert_eq!(mounted.association(existing).await?, existing_association);
    Ok(())
}

#[tokio::test]
async fn policy_denial_rolls_back_both_staged_rows() -> TestResult {
    let mounted = Mounted::start().await?;
    let session = "draft-ambiguous-policy";
    sqlx::query(
        "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role,
             thread_id, resource_id, session_id, branch, status, created_at)
         SELECT gen_random_uuid(), 'local', project, 'work-item', 'primary', $1, 'local', $1, 'main', 'active', now()
         FROM unnest($2::text[]) AS project",
    )
    .bind(session)
    .bind([FIRST, SECOND].as_slice())
    .execute(&mounted.pool)
    .await?;
    mounted
        .assert_rejected(
            session,
            session,
            json!(FIRST),
            StatusCode::INTERNAL_SERVER_ERROR,
        )
        .await
}

#[tokio::test]
async fn commit_failure_does_not_publish_a_draft() -> TestResult {
    let mounted = Mounted::start().await?;
    sqlx::raw_sql(
        "CREATE FUNCTION reject_draft_commit() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN RAISE EXCEPTION 'test deferred draft rejection'; END;
         $$;
         CREATE CONSTRAINT TRIGGER reject_draft_commit AFTER INSERT ON source_control_sessions
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION reject_draft_commit();",
    )
    .execute(&mounted.pool)
    .await?;
    let session = "draft-commit-failure";
    mounted
        .assert_rejected(
            session,
            session,
            json!(FIRST),
            StatusCode::INTERNAL_SERVER_ERROR,
        )
        .await
}
