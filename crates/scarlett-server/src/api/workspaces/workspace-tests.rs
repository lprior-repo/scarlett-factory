use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::live_sessions::session_sandbox_start::StartLive;
use scarlett_runtime::session_runtime::{
    LiveSession, SessionRegistry, SessionSpec,
    workspace_fs::FsError,
    workspace_registration::{ReadError, WorkspaceBinding},
    workspace_scope::WorkspaceScope,
};
use scarlett_runtime::workspace::local_sandbox::{LocalFactorySandbox, SandboxEnv};
use serde_json::{Value, json};
use std::{
    error::Error,
    fs,
    future::{Future, poll_fn},
    path::PathBuf,
    pin::pin,
    sync::{Arc, mpsc},
    task::Poll,
    time::Duration,
};
use tokio::{sync::oneshot, time::timeout};
use tower::ServiceExt;
use uuid::Uuid;

#[path = "../http/mounted-contracts/agentplans.rs"]
mod agentplans;
#[path = "../http/mounted-contracts/directworkspacereads.rs"]
mod directworkspacereads;
#[path = "../http/mounted-contracts/directworkspacesearch.rs"]
mod directworkspacesearch;
#[path = "../http/mounted-contracts/workspaceskills.rs"]
mod workspaceskills;
#[path = "../http/mounted-contracts/workspace-registry-reads.rs"]
mod registry_reads;

const PUBLIC: &str = "workspace-public-session";
const ROW: &str = "7b000000-0000-4000-8000-000000000001";
const LINK: &str = "7b000000-0000-4000-8000-000000000002";
pub(in crate::units) const PROJECT: &str = "7b000000-0000-4000-8000-000000000003";
const REPOSITORY: &str = "7b000000-0000-4000-8000-000000000004";
pub(in crate::units) const KEY: &str =
    "mfw-7b000000-0000-4000-8000-000000000002-7b000000-0000-4000-8000-000000000001-web-factory";
const PREFIX: &str = "/api/workspaces";
const OTHER_PROJECT: &str = "7b000000-0000-4000-8000-000000000007";
const IO_DEADLINE: Duration = Duration::from_secs(5);
const MAX_TEST_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const SEED: &str = "
INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
VALUES ('7b000000-0000-4000-8000-000000000003', 'local', 'local', 'Replay checkout', now(), now()),
       ('7b000000-0000-4000-8000-000000000007', 'local', 'local', 'Other project', now(), now());
INSERT INTO source_control_installations (id, integration_id, org_id, connected_by_user_id, external_id, provider_metadata, created_at)
VALUES ('7b000000-0000-4000-8000-000000000005', 'github', 'local', 'local', 'fixture', '{}', now());
INSERT INTO source_control_repositories (id, installation_id, external_id, slug, provider_metadata, created_at, updated_at)
VALUES ('7b000000-0000-4000-8000-000000000004', '7b000000-0000-4000-8000-000000000005', 'fixture', 'example/replay repo', '{}', now(), now());
INSERT INTO factory_project_source_control_connections (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at)
VALUES ('7b000000-0000-4000-8000-000000000006', '7b000000-0000-4000-8000-000000000003', 'github', '7b000000-0000-4000-8000-000000000005', 'local', now());
INSERT INTO factory_project_repositories (id, connection_id, repository_id, created_at, updated_at)
VALUES ('7b000000-0000-4000-8000-000000000002', '7b000000-0000-4000-8000-000000000006', '7b000000-0000-4000-8000-000000000004', now(), now());
INSERT INTO source_control_sessions (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, visibility, sandbox_workdir, materialized_at, created_at, updated_at)
VALUES ('7b000000-0000-4000-8000-000000000001', 'workspace-public-session', '7b000000-0000-4000-8000-000000000002', '7b000000-0000-4000-8000-000000000003', 'local', 'local', 'work', 'main', 'private', '/not-a-runtime-workdir', now(), now(), now());
";

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

pub(in crate::units) struct Fixture {
    pub(in crate::units) router: Router,
    pool: sqlx::PgPool,
    sessions: Arc<SessionRegistry>,
    live: Arc<LiveSession>,
    binding: WorkspaceBinding,
    checkout: PathBuf,
    _db: ReplayDb,
    _temp: tempfile::TempDir,
}

impl Fixture {
    pub(in crate::units) async fn new() -> TestResult<Self> {
        Self::for_owner_with_bm25("local", false).await
    }

    async fn for_owner(owner: &str) -> TestResult<Self> {
        Self::for_owner_with_bm25(owner, false).await
    }

    async fn for_owner_with_bm25(owner: &str, bm25: bool) -> TestResult<Self> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let temp = tempfile::tempdir()?;
        let parent = temp.path().join("sandboxes");
        let sessions = Arc::new(SessionRegistry::new(LocalFactorySandbox::new(
            parent.to_str().ok_or("non-UTF-8 test path")?,
            SandboxEnv::Fixed(Default::default()),
        )));
        let live = sessions.create_session(SessionSpec {
            id: PUBLIC.to_owned(),
            owner_id: owner.to_owned(),
            resource_id: owner.to_owned(),
            resource_explicit: true,
            org_id: Some("local".to_owned()),
            thread_id: None,
            project_id: Some(PROJECT.to_owned()),
            initial_state: serde_json::from_value(
                json!({"factoryProjectId": PROJECT, "projectRepositoryId": LINK}),
            )?,
        })?;
        live.start_sandbox()?;
        let checkout = parent.join(PUBLIC).join("replay-repo");
        let binding = WorkspaceBinding {
            row_id: Uuid::parse_str(ROW)?,
            link_id: Uuid::parse_str(LINK)?,
            project_id: Uuid::parse_str(PROJECT)?,
            repository_id: Uuid::parse_str(REPOSITORY)?,
            repository_slug: "example/replay repo".to_owned(),
            org_id: "local".to_owned(),
            owner_id: owner.to_owned(),
            pinned_revision: None,
        };
        let mut storage = crate::units::agent_controller::test_support::storage_at(&db.url());
        storage.sessions = sessions.clone();
        storage.integrations = &["github"];
        storage.bm25_search = bm25;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect(&db.url())
            .await?;
        storage.pool = pool.clone();
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        sqlx::raw_sql(SEED).execute(&pool).await?;
        sqlx::query("UPDATE source_control_sessions SET user_id = $1 WHERE id = $2::uuid")
            .bind(owner)
            .bind(ROW)
            .execute(&pool)
            .await?;
        let not_materialized = fs::File::open(parent.join(PUBLIC))?;
        assert!(
            sessions
                .publish_materialized_checkout(
                    &pool,
                    &["github"],
                    &live,
                    binding.clone(),
                    not_materialized
                )
                .await
                .is_err()
        );
        fs::create_dir_all(checkout.join(".git"))?;
        let runtime = crate::units::DispatchRuntime::new(
            storage.pool.clone(),
            tokio::sync::watch::channel(false).1,
        );
        let router = crate::units::router(
            storage.clone(),
            Default::default(),
            Default::default(),
            crate::units::Original::Disabled,
            runtime,
        )
        .layer(axum::middleware::from_fn(|req, next| async move {
            crate::units::contract::agent_api::stored_scope::StoredScope::resolve(req, next).await
        }))
        .layer(axum::Extension(storage));
        Ok(Self {
            router,
            pool,
            sessions,
            live,
            binding,
            checkout,
            _db: db,
            _temp: temp,
        })
    }

    pub(in crate::units) async fn publish(&self) -> TestResult {
        self.sessions
            .publish_materialized_checkout(
                &self.pool,
                &["github"],
                &self.live,
                self.binding.clone(),
                fs::File::open(&self.checkout)?,
            )
            .await?;
        Ok(())
    }

    async fn send(
        &self,
        method: Method,
        tail: &str,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        self.request(method, &format!("{PREFIX}{tail}"), body).await
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        self.request_project(method, path, body, PROJECT).await
    }

    async fn request_project(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        project: &str,
    ) -> TestResult<(StatusCode, Value)> {
        request_project(&self.router, method, path, body, project).await
    }

    async fn unconfigured(&self, key: &str) -> TestResult {
        assert_eq!(
            self.send(Method::GET, &format!("/{key}"), None).await?,
            (StatusCode::OK, json!({"isWorkspaceConfigured": false}))
        );
        Ok(())
    }
}

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    request_project(router, method, path, body, PROJECT).await
}

async fn request_project(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
    project: &str,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("x-scarlett-project", project);
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    request_json(
        router,
        builder.body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))?,
    )
    .await
}

async fn request_json(router: &Router, request: Request<Body>) -> TestResult<(StatusCode, Value)> {
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), MAX_TEST_RESPONSE_BYTES).await?;
    let body = if bytes.is_empty() && status == StatusCode::METHOD_NOT_ALLOWED {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, body))
}

#[path = "workspace-start-tests.rs"]
mod start_tests;

async fn add_second_checkout(fixture: &Fixture) -> TestResult<String> {
    let id = "workspace-second-session";
    let row_id = Uuid::from_u128(2);
    sqlx::query("INSERT INTO source_control_sessions \
        (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, visibility, created_at, updated_at) \
        VALUES ($1::uuid, $2, $3, $4, 'local', 'local', 'second-work', 'main', 'private', now(), now())")
        .bind(row_id.to_string()).bind(id).bind(LINK).bind(PROJECT).execute(&fixture.pool).await?;
    let live = fixture.sessions.create_session(SessionSpec {
        id: id.to_owned(),
        owner_id: "local".to_owned(),
        resource_id: "local".to_owned(),
        resource_explicit: true,
        org_id: Some("local".to_owned()),
        thread_id: None,
        project_id: Some(PROJECT.to_owned()),
        initial_state: serde_json::from_value(
            json!({"factoryProjectId": PROJECT, "projectRepositoryId": LINK}),
        )?,
    })?;
    live.start_sandbox()?;
    let root = fixture
        ._temp
        .path()
        .join("sandboxes")
        .join(id)
        .join("replay-repo");
    fs::create_dir_all(root.join(".git"))?;
    fs::write(root.join("value"), b"two")?;
    let binding = WorkspaceBinding {
        row_id,
        ..fixture.binding.clone()
    };
    let key = binding.key();
    fixture
        .sessions
        .publish_materialized_checkout(
            &fixture.pool,
            &["github"],
            &live,
            binding,
            fs::File::open(root)?,
        )
        .await?;
    Ok(key)
}

struct HeldRead {
    release: mpsc::Sender<()>,
    task: tokio::task::JoinHandle<Result<Option<Result<Vec<u8>, FsError>>, ReadError>>,
}

async fn hold_read(fixture: &Fixture, key: &str) -> TestResult<HeldRead> {
    let entry = fixture
        .sessions
        .registered_workspace(key, &WorkspaceScope::of(&fixture.binding))
        .ok_or("checkout not registered")?;
    let scope = WorkspaceScope::of(&entry.binding());
    let escrow = entry
        .try_read(&fixture.pool, &["github"], &scope)?
        .ok_or("no read escrow")?;
    let (release, blocked) = mpsc::channel();
    let (entered, ready) = oneshot::channel();
    let task = tokio::spawn(escrow.run(move |checkout| {
        let _ = entered.send(());
        let _ = blocked.recv_timeout(Duration::from_secs(30));
        checkout
            .resolve_path("value")
            .and_then(|path| checkout.read(&path))
    }));
    timeout(IO_DEADLINE, ready).await??;
    Ok(HeldRead { release, task })
}

#[tokio::test]
async fn workspace_discovery_and_detail_reject_other_methods() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    for path in [PREFIX.to_owned(), format!("{PREFIX}/{KEY}")] {
        let (status, _) = fixture.request(Method::POST, &path, None).await?;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        let (status, _) = fixture.request(Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::OK);
    }
    Ok(())
}

#[tokio::test]
async fn workspace_api_rejects_another_project_read_and_write() -> TestResult {
    let fixture = Fixture::new().await?;
    fs::write(fixture.checkout.join("proof.txt"), b"yes")?;
    fixture.publish().await?;
    let read = format!("{PREFIX}/{KEY}/fs/read?path=proof.txt");
    let (status, body) = fixture.request(Method::GET, &read, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["content"], json!("yes"));
    let (status, _) = fixture
        .request_project(Method::GET, &read, None, OTHER_PROJECT)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = fixture
        .request_project(Method::GET, &format!("{PREFIX}/{KEY}"), None, OTHER_PROJECT)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"isWorkspaceConfigured":false}));
    let (status, body) = fixture
        .request_project(Method::GET, PREFIX, None, OTHER_PROJECT)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"workspaces":[]}));
    let (status, body) = fixture.request(Method::GET, PREFIX, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["workspaces"].as_array().map(Vec::len), Some(1));
    let (status, _) = fixture
        .request_project(
            Method::POST,
            &format!("{PREFIX}/{KEY}/fs/write"),
            Some(json!({"path":"proof.txt","content":"no"})),
            OTHER_PROJECT,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(fs::read(fixture.checkout.join("proof.txt"))?, b"yes");
    let (status, _) = fixture
        .request_project(
            Method::POST,
            &format!("{PREFIX}/{KEY}/skills-sh/install"),
            Some(json!({"owner":"demo","repo":"tools","skillName":"example"})),
            OTHER_PROJECT,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = fixture
        .request_project(
            Method::GET,
            &format!("{PREFIX}/{KEY}/skills"),
            None,
            OTHER_PROJECT,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"skills":[],"isSkillsConfigured":false}));
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_read_admission_leaves_a_db_connection() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    fs::write(fixture.checkout.join("value"), b"one")?;
    let second_key = add_second_checkout(&fixture).await?;
    let first = hold_read(&fixture, KEY).await?;
    let second = hold_read(&fixture, KEY).await?;
    let busy = (
        StatusCode::SERVICE_UNAVAILABLE,
        json!({"error":"Workspace filesystem is busy"}),
    );
    {
        let _unrelated_a = timeout(IO_DEADLINE, fixture.pool.acquire()).await??;
        assert_eq!(
            timeout(
                IO_DEADLINE,
                fixture.send(Method::GET, &format!("/{KEY}"), None)
            )
            .await??,
            busy
        );
    }
    let third = hold_read(&fixture, &second_key).await?;
    let second_read = format!("/{second_key}");
    let mut unrelated = timeout(IO_DEADLINE, fixture.pool.acquire()).await??;
    let value: i32 = timeout(
        IO_DEADLINE,
        sqlx::query_scalar("SELECT 42").fetch_one(&mut *unrelated),
    )
    .await??;
    assert_eq!(value, 42);
    drop(unrelated);
    assert_eq!(
        timeout(IO_DEADLINE, fixture.send(Method::GET, &second_read, None)).await??,
        busy
    );
    for (reader, expected) in [(first, b"one"), (second, b"one"), (third, b"two")] {
        reader.release.send(())?;
        let bytes = timeout(IO_DEADLINE, reader.task)
            .await???
            .ok_or("read was not completed")??;
        assert_eq!(bytes, expected.as_slice());
    }
    let (status, detail) = fixture.send(Method::GET, &second_read, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["isWorkspaceConfigured"], true);
    Ok(())
}

#[tokio::test]
async fn workspace_retirement_drains_admitted_reads_after_request_cancellation() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    fs::write(fixture.checkout.join("value"), b"one")?;
    let first = hold_read(&fixture, KEY).await?;
    let second = hold_read(&fixture, KEY).await?;
    first.task.abort();
    assert!(
        first
            .task
            .await
            .expect_err("cancelled read caller")
            .is_cancelled()
    );
    assert_eq!(
        timeout(
            IO_DEADLINE,
            fixture.send(Method::GET, &format!("/{KEY}"), None)
        )
        .await??,
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"Workspace filesystem is busy"})
        )
    );
    let mut retiring = pin!(fixture.sessions.retire_materialized_checkout(&fixture.live));
    assert!(
        poll_fn(|cx| Poll::Ready(retiring.as_mut().poll(cx)))
            .await
            .is_pending()
    );
    timeout(IO_DEADLINE, fixture.unconfigured(KEY)).await??;
    let unrelated: i32 = timeout(
        IO_DEADLINE,
        sqlx::query_scalar("SELECT 23").fetch_one(&fixture.pool),
    )
    .await??;
    assert_eq!(unrelated, 23);
    second.release.send(())?;
    let bytes = timeout(IO_DEADLINE, second.task)
        .await???
        .ok_or("read was not completed")??;
    assert_eq!(bytes, b"one".as_slice());
    assert!(
        fixture
            .sessions
            .registered_workspace(KEY, &WorkspaceScope::of(&fixture.binding))
            .is_some()
    );
    assert!(
        poll_fn(|cx| Poll::Ready(retiring.as_mut().poll(cx)))
            .await
            .is_pending()
    );
    first.release.send(())?;
    timeout(IO_DEADLINE, retiring).await??;
    assert!(
        fixture
            .sessions
            .registered_workspace(KEY, &WorkspaceScope::of(&fixture.binding))
            .is_none()
    );
    assert!(fixture.publish().await.is_err());
    Ok(())
}
