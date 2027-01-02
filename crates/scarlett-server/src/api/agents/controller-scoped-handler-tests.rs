use std::{error::Error, net::SocketAddr, sync::Arc};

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
use uuid::Uuid;

use super::{Registry, test_support::storage_at};
use crate::{
    connection_metadata::ConnectionMetadata,
    units::{
        DispatchRuntime, Original, contract::ProjectScope, router,
        session_reads::reaches_resource_for_create_in,
    },
};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

struct Fixture {
    app: Router,
    pool: PgPool,
    registry: Arc<Registry>,
    own: Uuid,
    foreign: Uuid,
    initial: String,
    foreign_initial: String,
    _stop: watch::Sender<bool>,
    _db: ReplayDb,
}

impl Fixture {
    async fn started() -> TestResult<Self> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage = storage_at(&db.url());
        let pool = storage.pool.clone();
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        let own = Uuid::new_v4();
        let foreign = Uuid::new_v4();
        for project in [own, foreign] {
            sqlx::query(
                "INSERT INTO projects \
                 (id,org_id,created_by,name,created_at,updated_at) \
                 VALUES ($1,'local','local','Scoped fixture',now(),now())",
            )
            .bind(project)
            .execute(&pool)
            .await?;
        }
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
        let fixture = Self {
            app,
            pool: pool.clone(),
            registry,
            own,
            foreign,
            initial: Uuid::new_v4().to_string(),
            foreign_initial: Uuid::new_v4().to_string(),
            _stop: stop,
            _db: db,
        };
        fixture
            .create_session(fixture.own, &fixture.initial)
            .await?;
        fixture
            .create_session(fixture.foreign, &fixture.foreign_initial)
            .await?;
        for (project, thread) in [(own, &fixture.initial), (foreign, &fixture.foreign_initial)] {
            sqlx::query(
                "UPDATE scarlett_threads SET org_id = 'local', project_id = $1 WHERE id = $2",
            )
            .bind(project)
            .bind(thread)
            .execute(&pool)
            .await?;
        }
        assert_eq!(
            fixture.thread_scope(&fixture.initial).await?,
            (Some("local".to_owned()), Some(own))
        );
        assert_eq!(
            fixture.thread_scope(&fixture.foreign_initial).await?,
            (Some("local".to_owned()), Some(foreign))
        );
        Ok(fixture)
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        project: Uuid,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        let mut builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(path)
            .header(header::HOST, "localhost")
            .header(header::ORIGIN, "http://localhost")
            .header(header::CONNECTION, "keep-alive")
            .header("x-scarlett-project", project.to_string())
            .extension(loopback());
        let body = match body {
            Some(value) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(value.to_string())
            }
            None => Body::empty(),
        };
        let response = self
            .app
            .clone()
            .layer(axum::Extension(ProjectScope::new(
                "local".to_owned(),
                project,
            )))
            .oneshot(builder.body(body)?)
            .await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 64 * 1024).await?;
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, body))
    }

    fn session_path(&self, session: Uuid) -> String {
        format!("/api/agent-controller/code/sessions/{session}")
    }

    async fn create_session(&self, session: Uuid, thread: &str) -> TestResult {
        let (status, body) = self
            .request(
                Method::POST,
                "/api/agent-controller/code/sessions",
                session,
                Some(json!({
                    "sessionId": session.to_string(),
                    "resourceId": session.to_string(),
                    "threadId": thread
                })),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["sessionId"], json!(session.to_string()));
        assert_eq!(body["resourceId"], json!(session.to_string()));
        assert_eq!(body["threadId"], json!(thread));
        Ok(())
    }

    async fn create_thread(&self, session: Uuid, scope: Uuid) -> TestResult<(StatusCode, Value)> {
        self.request(
            Method::POST,
            &format!("{}/threads", self.session_path(session)),
            scope,
            Some(json!({"title":"Scoped thread"})),
        )
        .await
    }

    async fn create_own_thread(&self) -> TestResult<String> {
        let (status, body) = self.create_thread(self.own, self.own).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["resourceId"], json!(self.own.to_string()));
        let thread = body["id"].as_str().ok_or("created thread id")?.to_owned();
        assert_eq!(
            self.thread_scope(&thread).await?,
            (Some("local".to_owned()), Some(self.own))
        );
        assert_eq!(
            self.registry.thread_for(&self.own.to_string()).await,
            Some(thread.clone())
        );
        Ok(thread)
    }

    async fn thread_scope(&self, thread: &str) -> TestResult<(Option<String>, Option<Uuid>)> {
        Ok(
            sqlx::query_as("SELECT org_id, project_id FROM scarlett_threads WHERE id = $1")
                .bind(thread)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    async fn metadata(&self, thread: &str) -> TestResult<Value> {
        Ok(
            sqlx::query_scalar("SELECT metadata FROM scarlett_threads WHERE id = $1")
                .bind(thread)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    async fn thread_count(&self, resource: Uuid) -> TestResult<i64> {
        Ok(
            sqlx::query_scalar(r#"SELECT count(*) FROM scarlett_threads WHERE "resourceId" = $1"#)
                .bind(resource.to_string())
                .fetch_one(&self.pool)
                .await?,
        )
    }

    async fn notification_count(&self) -> TestResult<i64> {
        Ok(
            sqlx::query_scalar("SELECT count(*) FROM scarlett_notifications")
                .fetch_one(&self.pool)
                .await?,
        )
    }

    async fn assert_foreign_create_rejected(&self, session: Uuid, scope: Uuid) -> TestResult {
        let before = self.thread_count(session).await?;
        let scope_before = self.thread_count(scope).await?;
        let live = self.registry.thread_for(&session.to_string()).await;
        let (status, body) = self.create_thread(session, scope).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(self.thread_count(session).await?, before);
        assert_eq!(self.thread_count(scope).await?, scope_before);
        assert_eq!(self.registry.thread_for(&session.to_string()).await, live);
        assert_eq!(
            self.registry.resource_for(&session.to_string()).await,
            Some(session.to_string())
        );
        Ok(())
    }
}

fn loopback() -> ConnectionMetadata {
    ConnectionMetadata::new(
        SocketAddr::from(([127, 0, 0, 1], 12345)),
        SocketAddr::from(([127, 0, 0, 1], 4111)),
    )
}

#[tokio::test]
async fn thread_create_stamps_the_route_project_and_rejects_cross_project_writes() -> TestResult {
    let fixture = Fixture::started().await?;
    fixture
        .assert_foreign_create_rejected(fixture.own, fixture.foreign)
        .await?;
    fixture
        .assert_foreign_create_rejected(fixture.foreign, fixture.own)
        .await?;
    fixture.create_own_thread().await?;
    fixture
        .assert_foreign_create_rejected(fixture.own, fixture.foreign)
        .await?;
    Ok(())
}

#[tokio::test]
async fn mode_state_and_permission_mutations_are_scoped_to_the_route_project() -> TestResult {
    let fixture = Fixture::started().await?;
    let thread = fixture.create_own_thread().await?;
    let base = fixture.session_path(fixture.own);

    let (status, body) = fixture
        .request(
            Method::POST,
            &format!("{base}/mode"),
            fixture.own,
            Some(json!({"modeId":"plan"})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        fixture.metadata(&thread).await?["currentModeId"],
        json!("plan")
    );
    let before = fixture.metadata(&thread).await?;
    let (status, body) = fixture
        .request(
            Method::POST,
            &format!("{base}/mode"),
            fixture.foreign,
            Some(json!({"modeId":"build"})),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(fixture.metadata(&thread).await?, before);

    let (status, body) = fixture
        .request(
            Method::PUT,
            &format!("{base}/state"),
            fixture.own,
            Some(json!({"state":{"thinkingLevel":"high"}})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        fixture.metadata(&thread).await?["thinkingLevel"],
        json!("high")
    );
    let before = fixture.metadata(&thread).await?;
    let (status, body) = fixture
        .request(
            Method::PUT,
            &format!("{base}/state"),
            fixture.foreign,
            Some(json!({"state":{"thinkingLevel":"low"}})),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(fixture.metadata(&thread).await?, before);

    let (status, body) = fixture
        .request(
            Method::PUT,
            &format!("{base}/permissions/category"),
            fixture.own,
            Some(json!({"category":"edit","policy":"allow"})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        fixture.metadata(&thread).await?["permissionRules"]["categories"]["edit"],
        json!("allow")
    );
    let before = fixture.metadata(&thread).await?;
    let (status, body) = fixture
        .request(
            Method::PUT,
            &format!("{base}/permissions/category"),
            fixture.foreign,
            Some(json!({"category":"edit","policy":"deny"})),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(fixture.metadata(&thread).await?, before);
    Ok(())
}

#[tokio::test]
async fn notifications_and_thread_reads_cannot_cross_the_route_project() -> TestResult {
    let fixture = Fixture::started().await?;
    let thread = fixture.create_own_thread().await?;
    let base = fixture.session_path(fixture.own);

    let (status, body) = fixture
        .request(
            Method::POST,
            &format!("{base}/notifications"),
            fixture.own,
            Some(json!({"source":"fixture","kind":"info","summary":"scoped"})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["accepted"], json!(true));
    let notification = body["notificationId"].as_str().ok_or("notification id")?;
    let stored: Option<String> = sqlx::query_scalar(
        r#"SELECT "resourceId" FROM scarlett_notifications WHERE "threadId" = $1 AND id = $2"#,
    )
    .bind(&thread)
    .bind(notification)
    .fetch_optional(&fixture.pool)
    .await?;
    assert_eq!(stored.as_deref(), Some(fixture.own.to_string().as_str()));
    let before = fixture.notification_count().await?;
    let (status, body) = fixture
        .request(
            Method::POST,
            &format!("{base}/notifications"),
            fixture.foreign,
            Some(json!({"source":"foreign","kind":"info","summary":"rejected"})),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(fixture.notification_count().await?, before);

    let (status, body) = fixture
        .request(Method::GET, &format!("{base}/threads"), fixture.own, None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["threads"]
            .as_array()
            .is_some_and(|threads| threads.iter().any(|row| row["id"] == json!(thread)))
    );
    let (status, body) = fixture
        .request(
            Method::GET,
            &format!("{base}/threads"),
            fixture.foreign,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let messages = format!("{base}/threads/{thread}/messages");
    let (status, body) = fixture
        .request(Method::GET, &messages, fixture.own, None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["messages"].is_array());
    let (status, body) = fixture
        .request(Method::GET, &messages, fixture.foreign, None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let foreign_messages = format!("{base}/threads/{}/messages", fixture.foreign_initial);
    let (status, body) = fixture
        .request(Method::GET, &foreign_messages, fixture.own, None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    Ok(())
}

#[tokio::test]
async fn foreign_thread_delete_leaves_the_stored_row_untouched() -> TestResult {
    let fixture = Fixture::started().await?;
    for (session, scope, thread) in [
        (
            fixture.foreign,
            fixture.own,
            fixture.foreign_initial.clone(),
        ),
        (fixture.own, fixture.own, fixture.foreign_initial.clone()),
        (fixture.own, fixture.foreign, fixture.initial.clone()),
    ] {
        let own_before = fixture.thread_count(fixture.own).await?;
        let foreign_before = fixture.thread_count(fixture.foreign).await?;
        let live = fixture.registry.thread_for(&session.to_string()).await;
        let scope_before = fixture.thread_scope(&thread).await?;
        let (status, body) = fixture
            .request(
                Method::DELETE,
                &format!("{}/threads/{thread}", fixture.session_path(session)),
                scope,
                None,
            )
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(fixture.thread_count(fixture.own).await?, own_before);
        assert_eq!(fixture.thread_count(fixture.foreign).await?, foreign_before);
        assert_eq!(
            fixture.registry.thread_for(&session.to_string()).await,
            live
        );
        assert_eq!(fixture.thread_scope(&thread).await?, scope_before);
    }
    let thread = fixture.create_own_thread().await?;
    let (status, body) = fixture
        .request(
            Method::DELETE,
            &format!("{}/threads/{thread}", fixture.session_path(fixture.own)),
            fixture.own,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let remaining: Option<String> =
        sqlx::query_scalar("SELECT id FROM scarlett_threads WHERE id = $1")
            .bind(&thread)
            .fetch_optional(&fixture.pool)
            .await?;
    assert_eq!(remaining, None);
    Ok(())
}

#[tokio::test]
async fn scoped_create_rejects_a_same_org_source_session_from_another_project() -> TestResult {
    let fixture = Fixture::started().await?;
    let connection = Uuid::new_v4();
    let repository = Uuid::new_v4();
    let source = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO factory_project_source_control_connections \
         (id,factory_project_id,integration_id,installation_id,created_by_user_id,created_at) \
         VALUES ($1,$2,'github','fixture','local',now())",
    )
    .bind(connection)
    .bind(fixture.foreign)
    .execute(&fixture.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_repositories \
         (id,connection_id,repository_id,created_at,updated_at) \
         VALUES ($1,$2,'repo-fixture',now(),now())",
    )
    .bind(repository)
    .bind(connection)
    .execute(&fixture.pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_sessions \
         (id,session_id,project_repository_id,factory_project_id,org_id,user_id,branch,base_branch,visibility,sandbox_workdir,materialized_at,created_at,updated_at) \
         VALUES ($1,$2,$3,$4,'local','local','work','main','shared','/unused',now(),now(),now())",
    )
    .bind(source)
    .bind(source.to_string())
    .bind(repository)
    .bind(fixture.foreign)
    .execute(&fixture.pool)
    .await?;
    assert!(
        !reaches_resource_for_create_in(
            &fixture.pool,
            &source.to_string(),
            &["github"],
            &ProjectScope::new("local".to_owned(), fixture.own),
        )
        .await?
    );
    assert!(
        reaches_resource_for_create_in(
            &fixture.pool,
            &source.to_string(),
            &["github"],
            &ProjectScope::new("local".to_owned(), fixture.foreign),
        )
        .await?
    );
    for (private_source, user_id, expected) in [
        (Uuid::new_v4(), "someone-else", false),
        (Uuid::new_v4(), "local", true),
    ] {
        sqlx::query(
            "INSERT INTO source_control_sessions \
             (id,session_id,project_repository_id,factory_project_id,org_id,user_id,branch,base_branch,visibility,sandbox_workdir,materialized_at,created_at,updated_at) \
             VALUES ($1,$2,$3,$4,'local',$5,$5,'main','private','/unused',now(),now(),now())",
        )
        .bind(private_source)
        .bind(private_source.to_string())
        .bind(repository)
        .bind(fixture.own)
        .bind(user_id)
        .execute(&fixture.pool)
        .await?;
        assert_eq!(
            reaches_resource_for_create_in(
                &fixture.pool,
                &private_source.to_string(),
                &["github"],
                &ProjectScope::new("local".to_owned(), fixture.own),
            )
            .await?,
            expected
        );
    }
    Ok(())
}
