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
use tokio::{
    sync::{Notify, oneshot, watch},
    time::timeout,
};
use tower::ServiceExt;
use uuid::Uuid;

#[path = "factory-mounted-contracts/agentplans.rs"]
mod agentplans;
#[path = "factory-mounted-contracts/directworkspacereads.rs"]
mod directworkspacereads;
#[path = "factory-mounted-contracts/directworkspacesearch.rs"]
mod directworkspacesearch;
#[path = "factory-mounted-contracts/workspacesearch.rs"]
mod workspacesearch;
#[path = "factory-mounted-contracts/workspaceskills.rs"]
mod workspaceskills;

const PUBLIC: &str = "workspace-public-session";
const ROW: &str = "7b000000-0000-4000-8000-000000000001";
const LINK: &str = "7b000000-0000-4000-8000-000000000002";
const PROJECT: &str = "7b000000-0000-4000-8000-000000000003";
const REPOSITORY: &str = "7b000000-0000-4000-8000-000000000004";
const KEY: &str =
    "mfw-7b000000-0000-4000-8000-000000000002-7b000000-0000-4000-8000-000000000001-web-factory";
const PREFIX: &str = "/api/workspaces";
const IO_DEADLINE: Duration = Duration::from_secs(5);
const MAX_TEST_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const SEED: &str = "
INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES ('7b000000-0000-4000-8000-000000000003', 'local', 'local', 'Replay checkout', now(), now());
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

struct Fixture {
    router: Router,
    pool: sqlx::PgPool,
    sessions: Arc<SessionRegistry>,
    live: Arc<LiveSession>,
    binding: WorkspaceBinding,
    checkout: PathBuf,
    _db: ReplayDb,
    _temp: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> TestResult<Self> {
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
        };
        let mut storage =
            crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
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
        let (_stop, stopped) = watch::channel(false);
        let runtime = crate::units::DispatchRuntime::new(pool.clone(), stopped);
        let router = crate::units::router(
            storage,
            Arc::default(),
            Arc::new(Notify::new()),
            crate::units::Original::Disabled,
            runtime,
        );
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

    async fn publish(&self) -> TestResult {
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
        request(&self.router, method, path, body).await
    }

    async fn fs(
        &self,
        method: Method,
        tail: &str,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        self.send(method, &format!("/{KEY}/fs/{tail}"), body).await
    }

    async fn unconfigured(&self, key: &str) -> TestResult {
        assert_eq!(
            self.send(Method::GET, &format!("/{key}"), None).await?,
            (StatusCode::OK, json!({"isWorkspaceConfigured": false}))
        );
        assert_eq!(
            self.send(Method::GET, &format!("/{key}/fs/list?path=/"), None)
                .await?,
            (
                StatusCode::OK,
                json!({"path":"/", "entries":[], "error":"No workspace filesystem configured"})
            )
        );
        assert_eq!(
            self.send(
                Method::POST,
                &format!("/{key}/fs/write"),
                Some(json!({"path":"unconfigured-write", "content":"should not exist"}))
            )
            .await?,
            (
                StatusCode::NOT_FOUND,
                json!({"error":"No workspace filesystem configured"})
            )
        );
        assert!(!self.checkout.join("unconfigured-write").exists());
        Ok(())
    }
}

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost");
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
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[path = "factory-mastra-api-workspace-start-tests.rs"]
mod start_tests;

#[tokio::test]
async fn mounted_workspace_bytes_and_retirement() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.unconfigured(KEY).await?;
    fixture.publish().await?;
    let (status, discovery) = fixture.send(Method::GET, "", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        discovery["workspaces"]
            .as_array()
            .ok_or("workspace list")?
            .len(),
        1
    );
    assert_eq!(discovery["workspaces"][0]["id"], KEY);
    assert_eq!(discovery["workspaces"][0]["source"], "mastra");
    assert_eq!(discovery["workspaces"][0]["safety"]["readOnly"], true);
    let (status, detail) = fixture.send(Method::GET, &format!("/{KEY}"), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["isWorkspaceConfigured"], true);
    assert_eq!(detail["filesystem"]["id"], format!("sandbox-fs:{KEY}"));
    assert_eq!(detail["filesystem"]["readOnly"], true);
    assert_eq!(detail["safety"]["readOnly"], true);
    fixture
        .unconfigured(&format!("mfw-{LINK}-{PUBLIC}-web-factory"))
        .await?;
    fixture
        .unconfigured(&format!("mfw-{REPOSITORY}-{ROW}-web-factory"))
        .await?;
    fixture.unconfigured("unknown").await?;
    let path = "proof/bytes.bin";
    fs::create_dir(fixture.checkout.join("proof"))?;
    fs::write(fixture.checkout.join(path), [0x00, 0xff, 0x41, 0x80])?;
    assert_eq!(
        fixture
            .fs(
                Method::GET,
                "read?path=proof%2Fbytes.bin&encoding=base64",
                None
            )
            .await?,
        (
            StatusCode::OK,
            json!({"path":path,"content":"AP9BgA==","type":"file"})
        )
    );
    assert_eq!(
        fixture
            .fs(Method::GET, "read?path=proof%2Fbytes.bin", None)
            .await?,
        (
            StatusCode::OK,
            json!({"path":path,"content":"\u{0}�A�","type":"file"})
        )
    );
    let (status, stat) = fixture
        .fs(Method::GET, "stat?path=proof%2Fbytes.bin", None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stat["path"], "/proof/bytes.bin");
    assert_eq!(stat["type"], "file");
    assert_eq!(stat["size"], 4);
    let unsupported = (
        StatusCode::FORBIDDEN,
        json!({"error":"Workspace is in read-only mode"}),
    );
    assert_eq!(
        fixture
            .fs(
                Method::POST,
                "write",
                Some(json!({"path":path, "content":"overwrite"}))
            )
            .await?,
        unsupported
    );
    assert_eq!(
        fixture
            .fs(
                Method::POST,
                "write",
                Some(json!({"path":"new-file", "content":"create"}))
            )
            .await?,
        unsupported
    );
    assert_eq!(
        fixture
            .fs(Method::POST, "mkdir", Some(json!({"path":"new-dir"})))
            .await?,
        unsupported
    );
    assert_eq!(
        fixture
            .fs(
                Method::DELETE,
                "delete?path=proof&recursive=true&force=true",
                None
            )
            .await?,
        unsupported
    );
    assert_eq!(
        fs::read(fixture.checkout.join(path))?,
        [0x00, 0xff, 0x41, 0x80]
    );
    assert!(!fixture.checkout.join("new-file").exists());
    assert!(!fixture.checkout.join("new-dir").exists());
    assert_eq!(
        fixture.fs(Method::GET, "read?path=absent", None).await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Path \"absent\" not found"})
        )
    );
    fixture
        .sessions
        .retire_materialized_checkout(&fixture.live)
        .await?;
    assert!(fixture.sessions.registered_workspace(KEY).is_none());
    assert!(fixture.publish().await.is_err());
    fixture.unconfigured(KEY).await?;
    assert_eq!(
        fixture.send(Method::GET, "", None).await?,
        (StatusCode::OK, json!({"workspaces": []}))
    );
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_revalidates_persisted_scope() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    fs::write(fixture.checkout.join("initially-owned"), b"yes")?;
    for (field, value, restored) in [
        ("org_id", "foreign", "local"),
        ("user_id", "another-user", "local"),
        ("project_repository_id", REPOSITORY, LINK),
        ("session_id", "different-public-id", PUBLIC),
    ] {
        let statement =
            format!("UPDATE source_control_sessions SET {field} = $1 WHERE id = $2::uuid");
        sqlx::query(&statement)
            .bind(value)
            .bind(ROW)
            .execute(&fixture.pool)
            .await?;
        fixture.unconfigured(KEY).await?;
        assert_eq!(
            fixture.send(Method::GET, "", None).await?,
            (StatusCode::OK, json!({"workspaces": []}))
        );
        sqlx::query(&statement)
            .bind(restored)
            .bind(ROW)
            .execute(&fixture.pool)
            .await?;
        assert_eq!(
            fixture
                .fs(Method::GET, "read?path=initially-owned", None)
                .await?,
            (
                StatusCode::OK,
                json!({"path":"initially-owned", "content":"yes", "type":"file"})
            )
        );
    }
    let (status, body) = fixture
        .request(
            Method::DELETE,
            &format!("/web/user-sessions/{PUBLIC}"),
            None,
        )
        .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({"removed":true})));
    assert!(fixture.sessions.registered_workspace(KEY).is_none());
    fixture.unconfigured(KEY).await?;
    assert_eq!(fs::read(fixture.checkout.join("initially-owned"))?, b"yes");
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_private_owner_and_org_visibility() -> TestResult {
    let fixture = Fixture::for_owner("another-user").await?;
    fixture.publish().await?;
    fixture.unconfigured(KEY).await?;
    assert_eq!(
        fixture.send(Method::GET, "", None).await?,
        (StatusCode::OK, json!({"workspaces": []}))
    );
    let index = format!("/{KEY}/index");
    let body = json!({"path":"shared","content":""});
    assert_eq!(
        fixture
            .send(Method::POST, &index, Some(body.clone()))
            .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"No workspace configured"})
        )
    );
    sqlx::query("UPDATE source_control_sessions SET visibility = 'shared' WHERE id = $1::uuid")
        .bind(ROW)
        .execute(&fixture.pool)
        .await?;
    fs::write(fixture.checkout.join("shared"), b"same organization")?;
    assert_eq!(
        fixture.fs(Method::GET, "read?path=shared", None).await?,
        (
            StatusCode::OK,
            json!({"path":"shared", "content":"same organization", "type":"file"})
        )
    );
    assert_eq!(
        fixture.send(Method::POST, &index, Some(body)).await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Workspace does not have search configured"})
        )
    );
    sqlx::query("UPDATE source_control_sessions SET org_id = 'foreign' WHERE id = $1::uuid")
        .bind(ROW)
        .execute(&fixture.pool)
        .await?;
    assert_eq!(
        fixture
            .send(
                Method::POST,
                &index,
                Some(json!({"path":"shared","content":"same organization"}))
            )
            .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"No workspace configured"})
        )
    );
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_bm25_ranked_search_and_stale_documents() -> TestResult {
    let fixture = Fixture::for_owner_with_bm25("local", true).await?;
    fixture.publish().await?;
    let alpha = "alpha.txt";
    let beta = "beta.txt";
    fs::write(
        fixture.checkout.join(alpha),
        "the rust ledger compiles the rust ledger",
    )?;
    fs::write(fixture.checkout.join(beta), "the ledger compiles once")?;
    let index = format!("/{KEY}/index");
    let alpha_body = json!({"path": alpha, "content": "the rust ledger compiles the rust ledger"});
    assert_eq!(
        fixture
            .send(Method::POST, &index, Some(alpha_body.clone()))
            .await?,
        (StatusCode::OK, json!({"success": true, "path": alpha}))
    );
    assert_eq!(
        fixture
            .send(
                Method::POST,
                &index,
                Some(json!({"path": beta, "content": "the ledger compiles once"}))
            )
            .await?,
        (StatusCode::OK, json!({"success": true, "path": beta}))
    );
    assert_eq!(
        fixture
            .send(Method::POST, &index, Some(alpha_body.clone()))
            .await?,
        (StatusCode::OK, json!({"success": true, "path": alpha}))
    );
    let (status, detail) = fixture.send(Method::GET, &format!("/{KEY}"), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["capabilities"]["canBM25"], true);
    assert_eq!(detail["capabilities"]["canVector"], false);
    assert_eq!(detail["capabilities"]["canHybrid"], false);
    let (status, body) = fixture
        .send(Method::GET, &format!("/{KEY}/search?query=rust"), None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["query"], "rust");
    assert_eq!(body["mode"], "bm25");
    let results = body["results"].as_array().ok_or("results")?;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["id"], alpha);
    assert_eq!(
        results[0]["content"],
        "the rust ledger compiles the rust ledger"
    );
    assert_eq!(results[0]["lineRange"], json!({"start": 1, "end": 1}));
    assert_eq!(results[0]["scoreDetails"]["bm25"], results[0]["score"]);
    assert!(results[0]["score"].as_f64().ok_or("score")? > 0.0);
    let (status, body) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/search?query=rust%20ledger%20rust"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let results = body["results"].as_array().ok_or("results")?;
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["id"], alpha);
    assert_eq!(results[1]["id"], beta);
    assert!(
        results[0]["score"].as_f64().ok_or("score")?
            > results[1]["score"].as_f64().ok_or("score")?
    );
    let (status, body) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/search?query=rust%20ledger%20rust&topK=1"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let results = body["results"].as_array().ok_or("results")?;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["id"], alpha);
    let (status, body) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/search?query=rust%20ledger%20rust&minScore=1000"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["results"].as_array().ok_or("results")?.len(), 0);
    let (status, body) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/search?query=rust%20ledger%20rust&topK=0"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["results"].as_array().ok_or("zero topK results")?.len(),
        0
    );
    fs::write(
        fixture.checkout.join(alpha),
        "a completely different payload entirely",
    )?;
    let (status, body) = fixture
        .send(Method::GET, &format!("/{KEY}/search?query=rust"), None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["results"].as_array().ok_or("results")?.len(), 0);
    fs::remove_file(fixture.checkout.join(beta))?;
    let (status, body) = fixture
        .send(Method::GET, &format!("/{KEY}/search?query=ledger"), None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["results"].as_array().ok_or("results")?.len(), 0);
    assert_eq!(
        fixture
            .send(
                Method::POST,
                &index,
                Some(json!({"path": beta, "content": "the ledger compiles once"}))
            )
            .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error": format!("Path \"{beta}\" not found")})
        )
    );
    assert_eq!(
        fixture
            .send(Method::GET, "/mfw-unknown/search?query=rust", None)
            .await?,
        (
            StatusCode::OK,
            json!({"results": [], "query": "rust", "mode": "bm25"})
        )
    );
    assert_eq!(
        fixture
            .send(
                Method::GET,
                &format!("/{KEY}/search?query=rust&mode=vector"),
                None
            )
            .await?,
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Vector search requires vector configuration."})
        )
    );
    assert_eq!(
        fixture
            .send(
                Method::GET,
                &format!("/{KEY}/search?query=rust&mode=hybrid"),
                None
            )
            .await?,
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Hybrid search requires both vector and BM25 configuration."})
        )
    );
    fixture
        .sessions
        .retire_materialized_checkout(&fixture.live)
        .await?;
    assert_eq!(
        fixture
            .send(Method::GET, &format!("/{KEY}/search?query=ledger"), None)
            .await?,
        (
            StatusCode::OK,
            json!({"results": [], "query": "ledger", "mode": "bm25"})
        )
    );
    assert_eq!(
        fixture.send(Method::POST, &index, Some(alpha_body)).await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error": "No workspace configured"})
        )
    );
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_bm25_default_off_preserves_disabled_lane() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    fs::write(fixture.checkout.join("value"), "ledger compiles rust")?;
    assert_eq!(
        fixture
            .send(
                Method::POST,
                &format!("/{KEY}/index"),
                Some(json!({"path": "value", "content": "ledger compiles rust"}))
            )
            .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error": "Workspace does not have search configured"})
        )
    );
    assert_eq!(
        fixture
            .send(Method::GET, &format!("/{KEY}/search?query=rust"), None)
            .await?,
        (
            StatusCode::OK,
            json!({"results": [], "query": "rust", "mode": "bm25"})
        )
    );
    let (status, detail) = fixture.send(Method::GET, &format!("/{KEY}"), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["capabilities"]["canBM25"], false);
    Ok(())
}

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
        .registered_workspace(key)
        .ok_or("checkout not registered")?;
    let escrow = entry
        .try_read(&fixture.pool, &["github"], "local", "local")?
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
        let _unrelated_b = timeout(IO_DEADLINE, fixture.pool.acquire()).await??;
        assert_eq!(
            timeout(
                IO_DEADLINE,
                fixture.fs(Method::GET, "read?path=value", None)
            )
            .await??,
            busy
        );
    }
    let third = hold_read(&fixture, &second_key).await?;
    let second_read = format!("/{second_key}/fs/read?path=value");
    let mut unrelated = timeout(IO_DEADLINE, fixture.pool.acquire()).await??;
    assert_eq!(
        timeout(IO_DEADLINE, fixture.send(Method::GET, &second_read, None)).await??,
        busy
    );
    let value: i32 = timeout(
        IO_DEADLINE,
        sqlx::query_scalar("SELECT 42").fetch_one(&mut *unrelated),
    )
    .await??;
    assert_eq!(value, 42);
    drop(unrelated);
    for (reader, expected) in [(first, b"one"), (second, b"one"), (third, b"two")] {
        reader.release.send(())?;
        let bytes = timeout(IO_DEADLINE, reader.task)
            .await???
            .ok_or("read was not completed")??;
        assert_eq!(bytes, expected.as_slice());
    }
    assert_eq!(
        fixture.send(Method::GET, &second_read, None).await?,
        (
            StatusCode::OK,
            json!({"path":"value", "content":"two", "type":"file"})
        )
    );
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
            fixture.fs(Method::GET, "read?path=value", None)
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
    assert!(fixture.sessions.registered_workspace(KEY).is_some());
    assert!(
        poll_fn(|cx| Poll::Ready(retiring.as_mut().poll(cx)))
            .await
            .is_pending()
    );
    first.release.send(())?;
    timeout(IO_DEADLINE, retiring).await??;
    assert!(fixture.sessions.registered_workspace(KEY).is_none());
    assert!(fixture.publish().await.is_err());
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_flags_encodings_and_budgets() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    assert_eq!(
        fixture
            .fs(
                Method::POST,
                "mkdir",
                Some(json!({"path":"never/child","recursive":"1"}))
            )
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    assert!(!fixture.checkout.join("never").exists());
    fs::create_dir_all(fixture.checkout.join("a/b"))?;
    fs::write(fixture.checkout.join("a/b/text"), "λ🚀")?;
    assert_eq!(
        fixture
            .fs(Method::GET, "read?path=/a/b/text&encoding=utf-8", None)
            .await?,
        (
            StatusCode::OK,
            json!({"path":"/a/b/text","content":"λ🚀","type":"file"})
        )
    );
    assert_eq!(
        fixture
            .fs(Method::GET, "list?path=a&recursive=false", None)
            .await?,
        (
            StatusCode::OK,
            json!({"path":"a","entries":[{"name":"b","type":"directory"}]})
        )
    );
    assert_eq!(
        fixture
            .fs(Method::GET, "list?path=a&recursive=true", None)
            .await?,
        (
            StatusCode::OK,
            json!({"path":"a","entries":[{"name":"b","type":"directory"},{"name":"b/text","type":"file"}]})
        )
    );
    assert_eq!(
        fixture
            .fs(Method::DELETE, "delete?path=a&force=1", None)
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );

    let max_file_bytes = 3 * 1024 * 1024;
    fs::write(
        fixture.checkout.join("max-sized"),
        vec![b'x'; max_file_bytes],
    )?;
    let (status, body) = fixture.fs(Method::GET, "read?path=max-sized", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["path"], "max-sized");
    assert_eq!(body["type"], "file");
    let expected_content = "x".repeat(max_file_bytes);
    assert_eq!(body["content"].as_str(), Some(expected_content.as_str()));
    let too_large = max_file_bytes + 1;
    fs::File::create(fixture.checkout.join("huge"))?.set_len(u64::try_from(too_large)?)?;
    assert_eq!(
        fixture
            .fs(Method::GET, "read?path=huge&encoding=base64", None)
            .await?
            .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    fs::create_dir(fixture.checkout.join("many"))?;
    for i in 0..1024 {
        fs::write(fixture.checkout.join(format!("many/{i}")), [])?;
    }
    let (status, boundary) = fixture.fs(Method::GET, "list?path=many", None).await?;
    assert_eq!(status, StatusCode::OK);
    let entries = boundary["entries"]
        .as_array()
        .ok_or("bounded list entries")?;
    assert_eq!(entries.len(), 1024);
    assert!(entries.contains(&json!({"name":"0", "type":"file"})));
    assert!(entries.contains(&json!({"name":"1023", "type":"file"})));
    fs::write(fixture.checkout.join("many/1024"), [])?;
    assert_eq!(
        fixture.fs(Method::GET, "list?path=many", None).await?.0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    Ok(())
}
