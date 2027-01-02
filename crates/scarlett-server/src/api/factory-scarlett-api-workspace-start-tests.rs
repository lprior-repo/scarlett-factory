use std::path::Path;
use std::process::Command;

use super::super::registrations;
use super::*;
use crate::units::{
    ProjectReads, factory_request_auth::RequestAuth, factory_session_workspace::Mappings,
};
use scarlett_runtime::session_runtime::workspace_scope::WorkspaceScope;

#[path = "factory-mounted-contracts/githubpublish.rs"]
mod githubpublish;
#[path = "factory-mounted-contracts/workspacesession.rs"]
mod workspacesession;
#[path = "factory-mounted-contracts/workspacewrites.rs"]
mod workspacewrites;

struct Native {
    storage: ProjectReads,
    temp: tempfile::TempDir,
    _db: ReplayDb,
}

impl Native {
    async fn new() -> TestResult<Self> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("sandboxes");
        fs::create_dir(&root)?;
        let mut storage =
            crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
                &db.url(),
            );
        storage.sessions = Self::registry(&root)?;
        storage.integrations = &["github"];
        storage.pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect(&db.url())
            .await?;
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        crate::units::factory_router::ensure_github_project_schema(&storage.pool)
            .await
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        sqlx::raw_sql(SEED).execute(&storage.pool).await?;
        Ok(Self {
            storage,
            temp,
            _db: db,
        })
    }

    fn router(&self) -> Router {
        crate::units::test_app(self.storage.clone())
    }

    fn registry(root: &Path) -> TestResult<Arc<SessionRegistry>> {
        Ok(Arc::new(SessionRegistry::new(LocalFactorySandbox::new(
            root.to_str().ok_or("test root is not UTF-8")?,
            SandboxEnv::Fixed(Default::default()),
        ))))
    }

    fn restart_registry(&mut self) -> TestResult {
        self.storage.sessions = Self::registry(&self.temp.path().join("sandboxes"))?;
        Ok(())
    }

    fn checkout(&self) -> PathBuf {
        self.temp
            .path()
            .join("sandboxes")
            .join(PUBLIC)
            .join("replay-repo")
    }

    fn mapping(&mut self, mirror: &Path, revision: &str, row: &str) -> TestResult {
        self.mapping_repo(mirror, revision, row, "example/replay repo")
    }

    fn mapping_repo(&mut self, mirror: &Path, revision: &str, row: &str, slug: &str) -> TestResult {
        self.mapping_repo_with_write(mirror, revision, row, slug, false)
    }

    fn mapping_repo_with_write(
        &mut self,
        mirror: &Path,
        revision: &str,
        row: &str,
        slug: &str,
        writable: bool,
    ) -> TestResult {
        let path = self.temp.path().join("operator-map.json");
        fs::write(&path, json!([{
            "session_id": PUBLIC, "session_row_id": row, "org_id": "local", "owner_id": "local",
            "factory_project_id": PROJECT, "project_repository_id": LINK, "repository_id": REPOSITORY,
            "repository_slug": slug, "mirror_path": mirror, "revision": revision, "writable": writable,
        }]).to_string())?;
        let mappings = if writable {
            Mappings::load_with_policy(&path, true, Some("yes"))?
        } else {
            Mappings::load(&path)?
        };
        self.storage.session_workspace_map = Some(Arc::new(mappings));
        Ok(())
    }
}

async fn start(router: &Router) -> TestResult<(StatusCode, Value)> {
    request(
        router,
        Method::POST,
        &format!("/web/user-sessions/{PUBLIC}/sandbox/start"),
        None,
    )
    .await
}

async fn absent(router: &Router) -> TestResult {
    assert_eq!(
        request(router, Method::GET, PREFIX, None).await?,
        (StatusCode::OK, json!({"workspaces":[]}))
    );
    assert_eq!(
        request(router, Method::GET, &format!("{PREFIX}/{KEY}"), None).await?,
        (StatusCode::OK, json!({"isWorkspaceConfigured":false}))
    );
    Ok(())
}

fn git(cwd: &Path, args: &[&str]) -> TestResult<String> {
    let output = Command::new("/usr/bin/git")
        .current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .output()?;
    assert!(
        output.status.success(),
        "Git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

fn seed_git(parent: &Path) -> TestResult<(PathBuf, String)> {
    let author = parent.join("author");
    fs::create_dir(&author)?;
    git(&author, &["init", "--template=", "--initial-branch=work"])?;
    git(&author, &["config", "user.name", "Fixture"])?;
    git(&author, &["config", "user.email", "fixture@localhost"])?;
    fs::create_dir(author.join("proof"))?;
    fs::write(author.join("proof/bytes.bin"), [0_u8, 255, 65, 128])?;
    fs::write(author.join("proof/text.txt"), "snapshot λ\n")?;
    git(&author, &["add", "proof"])?;
    git(&author, &["commit", "-m", "Pinned snapshot"])?;
    let pin = git(&author, &["rev-parse", "HEAD"])?;
    fs::write(author.join("proof/bytes.bin"), b"not the pinned bytes")?;
    git(&author, &["commit", "-am", "Moving branch tip"])?;
    git(
        parent,
        &[
            "clone",
            "--bare",
            "--template=",
            "--no-local",
            "author",
            "mirror.git",
        ],
    )?;
    Ok((parent.join("mirror.git"), pin))
}

#[tokio::test]
async fn mounted_workspace_refuses_foreign_private_session_data() -> TestResult {
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    native.mapping(&mirror, &pin, ROW)?;
    let router = native.router();

    assert_eq!(
        start(&router).await?,
        (StatusCode::OK, json!({"started":true}))
    );
    let detail = format!("/web/user-sessions/{PUBLIC}");
    let files = format!("/web/workspace/files?workspacePath={PUBLIC}");
    let content = format!("/web/workspace/file?workspacePath={PUBLIC}&path=proof%2Ftext.txt");
    assert_eq!(
        request(&router, Method::GET, &detail, None).await?.0,
        StatusCode::OK
    );
    let (status, index) = request(&router, Method::GET, &files, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        index["paths"]
            .as_array()
            .ok_or("file index missing")?
            .contains(&json!("proof/text.txt"))
    );
    let (status, body) = request(&router, Method::GET, &content, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(body.to_string().contains("snapshot λ"));

    for (org, owner) in [
        ("local", "fixture-peer"),
        ("fixture-foreign-org", "fixture-peer"),
    ] {
        let before = sqlx::query_scalar::<_, Value>(
            "UPDATE source_control_sessions SET org_id=$2, user_id=$3, title='Private fixture title' \
             WHERE id=$1::uuid RETURNING to_jsonb(source_control_sessions)",
        )
        .bind(ROW)
        .bind(org)
        .bind(owner)
        .fetch_one(&native.storage.pool)
        .await?;
        for (method, path) in [
            (Method::POST, format!("{detail}/sandbox/start")),
            (Method::POST, format!("{detail}/sandbox/recreate")),
            (Method::DELETE, detail.clone()),
            (Method::GET, detail.clone()),
            (Method::GET, files.clone()),
            (Method::GET, content.clone()),
        ] {
            let (status, body) = request(&router, method.clone(), &path, None).await?;
            assert!(
                matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
                "{method} {path}: {status} {body}"
            );
            let text = body.to_string();
            for private in [
                PUBLIC,
                ROW,
                owner,
                "fixture-foreign-org",
                "Private fixture title",
                "snapshot λ",
                "proof/text.txt",
            ] {
                assert!(!text.contains(private), "{method} {path} exposed {private}");
            }
            let sep = if path.contains('?') { '&' } else { '?' };
            let claimed = Request::builder()
                .method(method)
                .uri(format!("{path}{sep}orgId={org}&userId={owner}"))
                .header("host", "localhost")
                .header("origin", "http://localhost")
                .header("content-type", "application/json")
                .header("x-org-id", org)
                .header("x-user-id", owner)
                .body(Body::from(json!({"orgId":org,"userId":owner}).to_string()))?;
            assert_eq!(request_json(&router, claimed).await?, (status, body));
        }
        let after = sqlx::query_scalar::<_, Value>(
            "SELECT to_jsonb(s) FROM source_control_sessions s WHERE id=$1::uuid",
        )
        .bind(ROW)
        .fetch_one(&native.storage.pool)
        .await?;
        assert_eq!(after, before);
        assert_eq!(git(&native.checkout(), &["rev-parse", "HEAD"])?, pin);
        assert_eq!(
            fs::read_to_string(native.checkout().join("proof/text.txt"))?,
            "snapshot λ\n"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_start_materializes_exact_pin_and_retires() -> TestResult {
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    native.mapping(&mirror, &pin, ROW)?;
    let router = native.router();
    absent(&router).await?;
    assert!(!native.checkout().exists());
    assert_eq!(
        start(&router).await?,
        (StatusCode::OK, json!({"started":true}))
    );
    assert_eq!(git(&native.checkout(), &["rev-parse", "HEAD"])?, pin);
    assert_eq!(git(&native.checkout(), &["remote"])?, "");
    let (status, discovery) = request(&router, Method::GET, PREFIX, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        discovery["workspaces"]
            .as_array()
            .ok_or("workspace list")?
            .len(),
        1
    );
    let discovered_workspace = &discovery["workspaces"][0];
    assert_eq!(discovered_workspace["id"], KEY);
    assert_eq!(discovered_workspace["source"], "legacy");
    assert!(discovered_workspace.get("agentId").is_none());
    let detail = format!("{PREFIX}/{KEY}");
    let (status, body) = request(&router, Method::GET, &detail, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["isWorkspaceConfigured"], true);
    assert_eq!(body["filesystem"]["readOnly"], true);
    assert_eq!(
        fs::read(native.checkout().join("proof/bytes.bin"))?,
        [0, 255, 65, 128]
    );
    assert_eq!(
        start(&router).await?,
        (StatusCode::OK, json!({"started":true}))
    );
    assert_eq!(
        request(
            &router,
            Method::DELETE,
            &format!("/web/user-sessions/{PUBLIC}"),
            None
        )
        .await?,
        (StatusCode::OK, json!({"removed":true}))
    );
    absent(&router).await?;
    assert!(
        native
            .storage
            .sessions
            .registered_workspace(
                KEY,
                &WorkspaceScope::new("local", uuid::Uuid::parse_str(PROJECT)?, "local"),
            )
            .is_none()
    );
    assert!(!native.checkout().exists());
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_revision_identity_fences_recycled_registration() -> TestResult {
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    native.mapping(&mirror, &pin, ROW)?;
    let first = native.router();
    assert_eq!(
        start(&first).await?,
        (StatusCode::OK, json!({"started": true}))
    );
    let auth = RequestAuth {
        project_id: Some(uuid::Uuid::parse_str(PROJECT)?),
        user_id: "local".to_owned(),
        org_id: "local".to_owned(),
    };
    let (captured_revision, captured) =
        registrations::read_with_identity(&native.storage, &auth, KEY, |_, revision| {
            revision.to_owned()
        })
        .await?
        .ok_or("pinned workspace read was not authorized")?;
    assert_eq!(captured_revision, pin);
    assert_eq!(captured.pinned_revision(), pin);
    let initial_lease = registrations::publication_lease(&native.storage, &auth, KEY, &captured)
        .await?
        .ok_or("current registration did not admit publication")?;
    assert_eq!(initial_lease.pinned_revision(), pin);
    initial_lease.release().await?;

    let old_session = native
        .storage
        .sessions
        .get_session(PUBLIC)
        .ok_or("session missing")?;
    native
        .storage
        .sessions
        .retire_materialized_checkout(&old_session)
        .await?;
    native.restart_registry()?;
    let recycled_revision = git(&mirror, &["rev-parse", "HEAD"])?;
    assert_ne!(recycled_revision, pin);
    native.mapping(&mirror, &recycled_revision, ROW)?;
    let recycled = native.router();
    assert_eq!(
        start(&recycled).await?,
        (StatusCode::OK, json!({"started": true}))
    );
    let (recycled_revision, current) =
        registrations::read_with_identity(&native.storage, &auth, KEY, |_, revision| {
            revision.to_owned()
        })
        .await?
        .ok_or("recycled pinned workspace read was not authorized")?;
    assert_eq!(current.pinned_revision(), recycled_revision);
    assert_ne!(current.pinned_revision(), captured.pinned_revision());
    assert!(!current.same_registration(&captured));
    assert!(
        registrations::publication_lease(&native.storage, &auth, KEY, &captured)
            .await?
            .is_none(),
        "recycled registration must not publish for the staged old identity"
    );
    let current_lease = registrations::publication_lease(&native.storage, &auth, KEY, &current)
        .await?
        .ok_or("current registration did not admit publication")?;
    assert_eq!(current_lease.pinned_revision(), recycled_revision);
    current_lease.release().await?;

    let recycled_session = native
        .storage
        .sessions
        .get_session(PUBLIC)
        .ok_or("recycled session missing")?;
    native
        .storage
        .sessions
        .retire_materialized_checkout(&recycled_session)
        .await?;
    native.restart_registry()?;
    native.mapping(&mirror, &pin, ROW)?;
    let same_revision = native.router();
    assert_eq!(
        start(&same_revision).await?,
        (StatusCode::OK, json!({"started": true}))
    );
    let (_, same_revision_identity) =
        registrations::read_with_identity(&native.storage, &auth, KEY, |_, revision| {
            revision.to_owned()
        })
        .await?
        .ok_or("same-revision registration read was not authorized")?;
    assert_eq!(same_revision_identity.pinned_revision(), pin);
    assert!(
        registrations::publication_lease(&native.storage, &auth, KEY, &captured)
            .await?
            .is_none(),
        "a recycled registration must reject the original registration identity"
    );
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_restart_rebuilds_owned_checkout_only() -> TestResult {
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    native.mapping(&mirror, &pin, ROW)?;
    let first = native.router();
    assert_eq!(
        start(&first).await?,
        (StatusCode::OK, json!({"started":true}))
    );
    let checkout = native.checkout();
    let marker = checkout.join("old-runtime-only");
    fs::write(&marker, b"previous incarnation")?;
    let sentinel = checkout.with_file_name("unrelated-sentinel");
    fs::write(&sentinel, b"not part of any checkout")?;
    std::os::unix::fs::symlink(&sentinel, checkout.join("outside"))?;

    native.restart_registry()?;
    let fresh = native.router();
    absent(&fresh).await?;
    assert_eq!(start(&fresh).await?.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(fs::read(&marker)?, b"previous incarnation");
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"])?, pin);
    drop(first);

    let different = git(&mirror, &["rev-parse", "HEAD"])?;
    native.mapping(&mirror, &different, ROW)?;
    let wrong_pin = native.router();
    assert_eq!(start(&wrong_pin).await?.0, StatusCode::CONFLICT);
    absent(&wrong_pin).await?;
    assert_eq!(fs::read(&marker)?, b"previous incarnation");

    fs::remove_dir_all(checkout.join(".git"))?;
    assert_eq!(
        start(&fresh).await?,
        (StatusCode::OK, json!({"started":true}))
    );
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"])?, pin);
    assert!(!marker.exists());
    assert_eq!(
        fs::read(checkout.join("proof/bytes.bin"))?,
        [0, 255, 65, 128]
    );
    assert_eq!(
        request(
            &fresh,
            Method::DELETE,
            &format!("/web/user-sessions/{PUBLIC}"),
            None
        )
        .await?,
        (StatusCode::OK, json!({"removed":true}))
    );
    absent(&fresh).await?;
    assert!(!checkout.exists());
    assert_eq!(fs::read(sentinel)?, b"not part of any checkout");
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_restart_does_not_publish_when_cleanup_exceeds_depth_limit() -> TestResult
{
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    native.mapping(&mirror, &pin, ROW)?;
    let first = native.router();
    assert_eq!(
        start(&first).await?,
        (StatusCode::OK, json!({"started":true}))
    );
    let deep_root = native.checkout().join("deep");
    let mut deepest = deep_root.clone();
    for _ in 0..96 {
        deepest.push("d");
    }
    fs::create_dir_all(&deepest)?;
    let preserved = deepest.join("unvisited");
    fs::write(&preserved, b"beyond cleanup bound")?;
    drop(first);
    native.restart_registry()?;
    let fresh = native.router();
    assert_eq!(
        start(&fresh).await?,
        (
            StatusCode::CONFLICT,
            json!({"error":"Exclusive ownership of the session workspace is unavailable"})
        )
    );
    absent(&fresh).await?;
    assert!(
        native
            .storage
            .sessions
            .registered_workspace(
                KEY,
                &WorkspaceScope::new("local", uuid::Uuid::parse_str(PROJECT)?, "local"),
            )
            .is_none()
    );
    assert_eq!(fs::read(preserved)?, b"beyond cleanup bound");

    fs::remove_dir_all(deep_root)?;
    assert_eq!(
        start(&fresh).await?,
        (StatusCode::OK, json!({"started":true}))
    );
    assert_eq!(git(&native.checkout(), &["rev-parse", "HEAD"])?, pin);
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_start_refuses_adoption_and_unsupported_sessions() -> TestResult {
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    native.mapping(&mirror, &pin, REPOSITORY)?;
    let router = native.router();
    assert_eq!(start(&router).await?.0, StatusCode::CONFLICT);
    native.storage.version_control_configured = true;
    assert_eq!(
        start(&native.router()).await?,
        (StatusCode::OK, json!({"started":true}))
    );
    absent(&native.router()).await?;
    assert!(!native.checkout().exists());

    native.mapping(&mirror, &pin, ROW)?;
    let router = native.router();
    for (set, clear) in [
        (
            "UPDATE factory_projects SET workspace_setup_command = 'exit 1'",
            "UPDATE factory_projects SET workspace_setup_command = NULL",
        ),
        (
            "INSERT INTO source_control_session_repositories (id, session_id, project_repository_id, branch, pushed_at, created_at, updated_at) SELECT gen_random_uuid(), session_id, gen_random_uuid()::text, 'secondary', now(), now(), now() FROM source_control_sessions",
            "DELETE FROM source_control_session_repositories",
        ),
    ] {
        sqlx::query(set).execute(&native.storage.pool).await?;
        assert_eq!(
            start(&router).await?,
            (
                StatusCode::CONFLICT,
                json!({"error":"Session workspace requires one repository and no setup, teardown or active template"})
            )
        );
        absent(&router).await?;
        assert!(!native.checkout().exists());
        sqlx::query(clear).execute(&native.storage.pool).await?;
    }
    fs::create_dir(&native.checkout())?;
    fs::write(native.checkout().join("sentinel"), b"unowned")?;
    assert_eq!(
        start(&router).await?,
        (
            StatusCode::CONFLICT,
            json!({"error":"Exclusive ownership of the session workspace is unavailable"})
        )
    );
    absent(&router).await?;
    assert_eq!(fs::read(native.checkout().join("sentinel"))?, b"unowned");
    fs::remove_dir_all(native.checkout())?;
    native.mapping(&mirror, &"f".repeat(40), ROW)?;
    let broken = native.router();
    assert_eq!(
        start(&broken).await?,
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"Pinned local session checkout could not be materialized"})
        )
    );
    absent(&broken).await?;
    assert!(!native.checkout().exists());
    assert_eq!(
        start(&router).await?,
        (StatusCode::OK, json!({"started":true}))
    );
    fs::remove_dir_all(native.checkout().join(".git"))?;
    absent(&router).await?;
    assert_eq!(start(&router).await?.0, StatusCode::CONFLICT);
    Ok(())
}
