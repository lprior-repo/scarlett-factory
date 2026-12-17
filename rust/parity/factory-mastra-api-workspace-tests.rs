use axum::{Router, body::{Body, to_bytes}, http::{Method, StatusCode, Request}};
use dev::session_runtime::{LiveSession, SessionRegistry, SessionSpec, workspace_registration::WorkspaceBinding};
use factory_live_sessions::session_sandbox_start::StartLive;
use mastra_workspace::local_sandbox::{LocalFactorySandbox, SandboxEnv};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use std::{error::Error, fs, os::unix::fs::symlink, path::PathBuf, sync::Arc};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;
use uuid::Uuid;

const PUBLIC: &str = "workspace-public-session";
const ROW: &str = "7b000000-0000-4000-8000-000000000001";
const LINK: &str = "7b000000-0000-4000-8000-000000000002";
const PROJECT: &str = "7b000000-0000-4000-8000-000000000003";
const REPOSITORY: &str = "7b000000-0000-4000-8000-000000000004";
const KEY: &str = "mfw-7b000000-0000-4000-8000-000000000002-7b000000-0000-4000-8000-000000000001-web-factory";
const PREFIX: &str = "/api/workspaces";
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
    outside: PathBuf,
    _db: ReplayDb,
    _temp: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> TestResult<Self> {
        Self::for_owner("local").await
    }

    async fn for_owner(owner: &str) -> TestResult<Self> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let temp = tempfile::tempdir()?;
        let parent = temp.path().join("sandboxes");
        let sessions = Arc::new(SessionRegistry::new(LocalFactorySandbox::new(
            parent.to_str().ok_or("non-UTF-8 test path")?,
            SandboxEnv::Fixed(Default::default()),
        )));
        let live = sessions.create_session(SessionSpec {
            id: PUBLIC.to_owned(), owner_id: owner.to_owned(), resource_id: owner.to_owned(), resource_explicit: true,
            org_id: Some("local".to_owned()), thread_id: None, project_id: Some(PROJECT.to_owned()),
            initial_state: serde_json::from_value(json!({"factoryProjectId": PROJECT, "projectRepositoryId": LINK}))?,
        })?;
        live.start_sandbox()?;
        let checkout = parent.join(PUBLIC).join("replay-repo");
        let outside = parent.join(PUBLIC).join("sibling");
        fs::create_dir(&outside)?;
        fs::write(outside.join("sentinel"), b"outside-owned-checkout")?;
        let binding = WorkspaceBinding {
            row_id: Uuid::parse_str(ROW)?, link_id: Uuid::parse_str(LINK)?, project_id: Uuid::parse_str(PROJECT)?,
            repository_id: Uuid::parse_str(REPOSITORY)?, repository_slug: "example/replay repo".to_owned(),
            org_id: "local".to_owned(), owner_id: owner.to_owned(),
        };
        let mut storage = crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
        storage.sessions = sessions.clone();
        storage.integrations = &["github"];
        let pool = storage.pool.clone();
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        sqlx::raw_sql(SEED).execute(&pool).await?;
        sqlx::query("UPDATE source_control_sessions SET user_id = $1 WHERE id = $2::uuid")
            .bind(owner).bind(ROW).execute(&pool).await?;
        let not_materialized = fs::File::open(parent.join(PUBLIC))?;
        assert!(sessions.publish_materialized_checkout(&pool, &["github"], &live, binding.clone(), not_materialized).await.is_err());
        let output = std::process::Command::new("git").args(["init", "--quiet", "--template="]).arg(&checkout).output()?;
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let (_stop, stopped) = watch::channel(false);
        let runtime = crate::units::DispatchRuntime::new(pool.clone(), stopped);
        let router = crate::units::router(storage, Arc::default(), Arc::new(Notify::new()), crate::units::Original::Disabled, runtime);
        Ok(Self { router, pool, sessions, live, binding, checkout, outside, _db: db, _temp: temp })
    }

    async fn publish(&self) -> TestResult {
        self.sessions.publish_materialized_checkout(&self.pool, &["github"], &self.live, self.binding.clone(), fs::File::open(&self.checkout)?).await?;
        Ok(())
    }

    async fn send(&self, method: Method, tail: &str, body: Option<Value>) -> TestResult<(StatusCode, Value)> {
        self.request(method, tail, body, "localhost", "http://localhost").await
    }

    async fn request(&self, method: Method, tail: &str, body: Option<Value>, host: &str, origin: &str) -> TestResult<(StatusCode, Value)> {
        let mut builder = Request::builder().method(method).uri(format!("{PREFIX}{tail}")).header("host", host).header("origin", origin);
        if body.is_some() {
            builder = builder.header("content-type", "application/json");
        }
        let request = builder.body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))?;
        let response = self.router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 65_536).await?;
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    async fn fs(&self, method: Method, tail: &str, body: Option<Value>) -> TestResult<(StatusCode, Value)> {
        self.send(method, &format!("/{KEY}/fs/{tail}"), body).await
    }

    async fn unconfigured(&self, key: &str) -> TestResult {
        assert_eq!(self.send(Method::GET, &format!("/{key}"), None).await?, (StatusCode::OK, json!({"isWorkspaceConfigured": false})));
        assert_eq!(self.send(Method::GET, &format!("/{key}/fs/list?path=/"), None).await?, (StatusCode::OK, json!({"path":"/", "entries":[], "error":"No workspace filesystem configured"})));
        assert_eq!(self.send(Method::POST, &format!("/{key}/fs/write"), Some(json!({"path":"unconfigured-write", "content":"should not exist"}))).await?, (StatusCode::NOT_FOUND, json!({"error":"No workspace filesystem configured"})));
        assert!(!self.checkout.join("unconfigured-write").exists());
        Ok(())
    }
}

#[tokio::test]
async fn mounted_workspace_bytes_and_retirement() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.unconfigured(KEY).await?;
    fixture.publish().await?;
    let (status, discovery) = fixture.send(Method::GET, "", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(discovery["workspaces"].as_array().ok_or("workspace list")?.len(), 1);
    assert_eq!(discovery["workspaces"][0]["id"], KEY);
    assert_eq!(discovery["workspaces"][0]["source"], "mastra");
    let (status, detail) = fixture.send(Method::GET, &format!("/{KEY}"), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["isWorkspaceConfigured"], true);
    assert_eq!(detail["filesystem"]["id"], format!("sandbox-fs:{KEY}"));
    fixture.unconfigured(&format!("mfw-{LINK}-{PUBLIC}-web-factory")).await?;
    fixture.unconfigured(&format!("mfw-{REPOSITORY}-{ROW}-web-factory")).await?;
    fixture.unconfigured("unknown").await?;
    let path = "proof/bytes.bin";
    assert_eq!(fixture.fs(Method::POST, "write", Some(json!({"path":path,"content":"AP9BgA==","encoding":"base64"}))).await?, (StatusCode::OK, json!({"success":true,"path":path})));
    assert_eq!(fs::read(fixture.checkout.join(path))?, [0x00, 0xff, 0x41, 0x80]);
    assert_eq!(fixture.fs(Method::GET, "read?path=proof%2Fbytes.bin&encoding=base64", None).await?, (StatusCode::OK, json!({"path":path,"content":"AP9BgA==","type":"file"})));
    assert_eq!(fixture.fs(Method::GET, "read?path=proof%2Fbytes.bin", None).await?, (StatusCode::OK, json!({"path":path,"content":"\u{0}�A�","type":"file"})));
    let (status, stat) = fixture.fs(Method::GET, "stat?path=proof%2Fbytes.bin", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stat["path"], "/proof/bytes.bin");
    assert_eq!(stat["type"], "file");
    assert_eq!(stat["size"], 4);
    assert_eq!(fixture.fs(Method::DELETE, "delete?path=proof%2Fbytes.bin", None).await?, (StatusCode::OK, json!({"success":true,"path":path})));
    assert_eq!(fs::metadata(fixture.checkout.join(path)).unwrap_err().kind(), std::io::ErrorKind::NotFound);
    let missing = (StatusCode::NOT_FOUND, json!({"error":"Path \"proof/bytes.bin\" not found"}));
    assert_eq!(fixture.fs(Method::GET, "read?path=proof%2Fbytes.bin", None).await?, missing);
    assert_eq!(fixture.fs(Method::DELETE, "delete?path=proof%2Fbytes.bin&force=false", None).await?, missing);
    assert_eq!(fixture.fs(Method::DELETE, "delete?path=proof%2Fbytes.bin&force=true", None).await?, (StatusCode::OK, json!({"success":true,"path":path})));
    let held = fixture.sessions.registered_workspace(KEY).ok_or("workspace not registered")?
        .authorize(&fixture.pool, &["github"], "local", "local").await?.ok_or("workspace not authorized")?;
    fixture.sessions.retire_materialized_checkout(&fixture.live);
    assert!(held.with_checkout(|_| ()).is_none());
    assert!(fixture.publish().await.is_err());
    fixture.unconfigured(KEY).await?;
    assert_eq!(fixture.send(Method::GET, "", None).await?, (StatusCode::OK, json!({"workspaces": []})));
    assert_eq!(fs::read(fixture.outside.join("sentinel"))?, b"outside-owned-checkout");
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_refuses_unowned_and_replaced_paths() -> TestResult {
    let fixture = Fixture::new().await?;
    let mut incorrect = fixture.binding.clone();
    incorrect.repository_id = Uuid::nil();
    assert!(fixture.sessions.publish_materialized_checkout(&fixture.pool, &["github"], &fixture.live, incorrect, fs::File::open(&fixture.checkout)?).await.is_err());
    assert!(fixture.sessions.publish_materialized_checkout(&fixture.pool, &["github"], &fixture.live, fixture.binding.clone(), fs::File::open(&fixture.outside)?).await.is_err());
    fixture.unconfigured(KEY).await?;
    fixture.publish().await?;
    fs::write(fixture.checkout.join("local"), b"inside")?;
    let sentinel = fixture.outside.join("sentinel");
    symlink(&sentinel, fixture.checkout.join("escaped"))?;
    symlink(&fixture.outside, fixture.checkout.join("outside-dir"))?;
    symlink(fixture.outside.join("absent"), fixture.checkout.join("dangling"))?;
    symlink("local", fixture.checkout.join("alias"))?;
    fs::hard_link(&sentinel, fixture.checkout.join("hard"))?;
    fs::create_dir(fixture.checkout.join("tree"))?;
    fs::write(fixture.checkout.join("tree/stays"), b"inside tree")?;
    symlink(&sentinel, fixture.checkout.join("tree/link"))?;

    for (host, origin) in [("outside.invalid", "http://localhost"), ("localhost", "https://outside.invalid")] {
        let tail = format!("/{KEY}/fs/write");
        let body = json!({"path":"local","content":"denied"});
        assert_eq!(fixture.request(Method::POST, &tail, Some(body), host, origin).await?.0, StatusCode::UNAUTHORIZED);
    }
    for path in ["escaped", "dangling", "alias", "hard", "../sibling/sentinel", ".git/config"] {
        assert_eq!(fixture.fs(Method::GET, &format!("read?path={path}"), None).await?.0, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(fixture.fs(Method::POST, "write", Some(json!({"path":path,"content":"denied"}))).await?.0, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(fixture.fs(Method::DELETE, &format!("delete?path={path}&force=true&recursive=true"), None).await?.0, StatusCode::BAD_REQUEST, "{path}");
    }
    assert_eq!(fixture.fs(Method::GET, "list?path=outside-dir", None).await?.0, StatusCode::BAD_REQUEST);
    for (endpoint, body) in [("write", json!({"path":"outside-dir/new/file","content":"denied"})), ("mkdir", json!({"path":"outside-dir/new"}))] {
        assert_eq!(fixture.fs(Method::POST, endpoint, Some(body)).await?.0, StatusCode::BAD_REQUEST);
    }
    for path in ["/", ".", "//./", "tree"] {
        assert_eq!(fixture.fs(Method::DELETE, &format!("delete?path={path}&force=true&recursive=true"), None).await?.0, StatusCode::BAD_REQUEST);
    }
    assert_eq!(fs::read(fixture.checkout.join("local"))?, b"inside");
    assert_eq!(fs::read(fixture.checkout.join("tree/stays"))?, b"inside tree");
    assert_eq!(fs::read_link(fixture.checkout.join("tree/link"))?, sentinel);
    assert_eq!(fs::read_link(fixture.checkout.join("escaped"))?, sentinel);
    assert_eq!(fs::read_link(fixture.checkout.join("outside-dir"))?, fixture.outside);
    assert_eq!(fs::read_link(fixture.checkout.join("dangling"))?, fixture.outside.join("absent"));
    assert_eq!(fs::read_link(fixture.checkout.join("alias"))?, PathBuf::from("local"));
    assert_eq!(fs::read(fixture.checkout.join("hard"))?, b"outside-owned-checkout");
    assert_eq!(fs::read(&sentinel)?, b"outside-owned-checkout");
    assert_eq!(fs::read_dir(&fixture.outside)?.count(), 1);

    let mut absolute = url::form_urlencoded::Serializer::new(String::new());
    absolute.append_pair("path", fixture.checkout.join("local").to_str().ok_or("non-UTF-8 fixture path")?);
    let path = absolute.finish();
    let (status, result) = fixture.fs(Method::GET, &format!("read?{path}"), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["content"], "inside");
    let mut outside_absolute = url::form_urlencoded::Serializer::new(String::new());
    outside_absolute.append_pair("path", sentinel.to_str().ok_or("non-UTF-8 fixture path")?);
    assert_eq!(fixture.fs(Method::GET, &format!("read?{}", outside_absolute.finish()), None).await?.0, StatusCode::NOT_FOUND);

    let moved = fixture.checkout.with_file_name("disconnected-checkout");
    fs::rename(&fixture.checkout, &moved)?;
    symlink(&fixture.outside, &fixture.checkout)?;
    fixture.unconfigured(KEY).await?;
    fs::remove_file(&fixture.checkout)?;
    fs::create_dir(&fixture.checkout)?;
    fixture.unconfigured(KEY).await?;
    assert!(!moved.join("unconfigured-write").exists());
    assert_eq!(fs::read_dir(&fixture.outside)?.count(), 1);
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_directory_swap_never_follows_a_link() -> TestResult {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use std::sync::atomic::{AtomicBool, Ordering};

    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    let target = fixture.checkout.join("switch");
    let alias = fixture.checkout.join("other");
    fs::create_dir(&target)?;
    symlink(&fixture.outside, &alias)?;
    let outside_file = fixture.outside.join("race");
    fs::write(&outside_file, b"outside")?;
    let stop = Arc::new(AtomicBool::new(false));
    let swap_stop = stop.clone();
    let swap = std::thread::spawn(move || {
        for _ in 0..20_000 {
            if swap_stop.load(Ordering::Relaxed) {
                break;
            }
            renameat_with(CWD, &target, CWD, &alias, RenameFlags::EXCHANGE)?;
            std::thread::yield_now();
        }
        Ok::<_, rustix::io::Errno>(())
    });
    let result = async {
        for _ in 0..32 {
            let outcome = fixture.fs(Method::POST, "write", Some(json!({"path":"switch/race", "content":"inside"}))).await?;
            if !matches!(outcome.0, StatusCode::OK | StatusCode::BAD_REQUEST | StatusCode::CONFLICT) {
                return Err(format!("unexpected workspace race response: {outcome:?}").into());
            }
        }
        Ok::<_, Box<dyn Error>>(())
    }.await;
    stop.store(true, Ordering::Relaxed);
    swap.join().map_err(|_| "directory swap worker panicked")??;
    result?;
    assert_eq!(fs::read(outside_file)?, b"outside");
    assert_eq!(fs::read_dir(&fixture.outside)?.count(), 2);
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_revalidates_persisted_scope() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    for (field, value, restored) in [("org_id", "foreign", "local"), ("user_id", "another-user", "local"), ("project_repository_id", REPOSITORY, LINK), ("session_id", "different-public-id", PUBLIC)] {
        let statement = format!("UPDATE source_control_sessions SET {field} = $1 WHERE id = $2::uuid");
        sqlx::query(&statement).bind(value).bind(ROW).execute(&fixture.pool).await?;
        fixture.unconfigured(KEY).await?;
        assert_eq!(fixture.send(Method::GET, "", None).await?, (StatusCode::OK, json!({"workspaces": []})));
        sqlx::query(&statement).bind(restored).bind(ROW).execute(&fixture.pool).await?;
    }
    assert_eq!(fixture.fs(Method::POST, "write", Some(json!({"path":"initially-owned", "content":"yes"}))).await?.0, StatusCode::OK);
    crate::units::factory_session_mutations::retire_session(&fixture.pool, "local", ROW, PUBLIC).await?;
    assert!(fixture.sessions.registered_workspace(KEY).is_some());
    fixture.unconfigured(KEY).await?;
    assert_eq!(fs::read(fixture.checkout.join("initially-owned"))?, b"yes");
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_private_owner_and_org_visibility() -> TestResult {
    let fixture = Fixture::for_owner("another-user").await?;
    fixture.publish().await?;
    fixture.unconfigured(KEY).await?;
    assert_eq!(fixture.send(Method::GET, "", None).await?, (StatusCode::OK, json!({"workspaces": []})));
    sqlx::query("UPDATE source_control_sessions SET visibility = 'shared' WHERE id = $1::uuid")
        .bind(ROW).execute(&fixture.pool).await?;
    let (status, body) = fixture.fs(Method::POST, "write", Some(json!({"path":"shared", "content":"same organization"}))).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"success":true,"path":"shared"}));
    assert_eq!(fs::read(fixture.checkout.join("shared"))?, b"same organization");
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_flags_encodings_and_budgets() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    assert_eq!(fixture.fs(Method::POST, "write", Some(json!({"path":"never/created.txt", "content":"λ🚀", "recursive":false}))).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(fixture.fs(Method::POST, "mkdir", Some(json!({"path":"never/child", "recursive":"false"}))).await?.0, StatusCode::NOT_FOUND);
    assert!(!fixture.checkout.join("never").exists());
    assert_eq!(fixture.fs(Method::POST, "write", Some(json!({"path":"never/created.txt","content":"bogus!!!","encoding":"base64"}))).await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(fixture.fs(Method::POST, "mkdir", Some(json!({"path":"never/child","recursive":"1"}))).await?.0, StatusCode::BAD_REQUEST);
    assert!(!fixture.checkout.join("never").exists());
    assert_eq!(fixture.fs(Method::POST, "mkdir", Some(json!({"path":"a/b"}))).await?, (StatusCode::OK, json!({"success":true,"path":"a/b"})));
    assert_eq!(fixture.fs(Method::POST, "write", Some(json!({"path":"/a/b/text", "content":"λ🚀", "recursive":"false"}))).await?, (StatusCode::OK, json!({"success":true,"path":"/a/b/text"})));
    assert_eq!(fs::read(fixture.checkout.join("a/b/text"))?, "λ🚀".as_bytes());
    assert_eq!(fixture.fs(Method::GET, "read?path=/a/b/text&encoding=utf-8", None).await?, (StatusCode::OK, json!({"path":"/a/b/text","content":"λ🚀","type":"file"})));
    assert_eq!(fixture.fs(Method::GET, "list?path=a&recursive=false", None).await?, (StatusCode::OK, json!({"path":"a","entries":[{"name":"b","type":"directory"}]})));
    assert_eq!(fixture.fs(Method::GET, "list?path=a&recursive=true", None).await?, (StatusCode::OK, json!({"path":"a","entries":[{"name":"b","type":"directory"},{"name":"b/text","type":"file"}]})));
    assert_eq!(fixture.fs(Method::DELETE, "delete?path=a&force=1", None).await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(fixture.fs(Method::DELETE, "delete?path=a&recursive=false", None).await?.0, StatusCode::CONFLICT);
    assert_eq!(fs::read(fixture.checkout.join("a/b/text"))?, "λ🚀".as_bytes());
    assert_eq!(fixture.fs(Method::DELETE, "delete?path=a&recursive=true", None).await?, (StatusCode::OK, json!({"success":true,"path":"a"})));
    assert!(!fixture.checkout.join("a").exists());

    let too_large = 3 * 1024 * 1024 + 1;
    fs::File::create(fixture.checkout.join("huge"))?.set_len(too_large)?;
    assert_eq!(fixture.fs(Method::GET, "read?path=huge&encoding=base64", None).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    fs::write(fixture.checkout.join("small"), "keep")?;
    let content = "x".repeat(usize::try_from(too_large)?);
    assert_eq!(fixture.fs(Method::POST, "write", Some(json!({"path":"small", "content":content}))).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(fs::read(fixture.checkout.join("small"))?, b"keep");
    fs::create_dir(fixture.checkout.join("many"))?;
    for i in 0..1025 {
        fs::write(fixture.checkout.join(format!("many/{i}")), [])?;
    }
    assert_eq!(fixture.fs(Method::GET, "list?path=many", None).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(fixture.fs(Method::DELETE, "delete?path=many&recursive=true", None).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(fs::read_dir(fixture.checkout.join("many"))?.count(), 1025);
    Ok(())
}
