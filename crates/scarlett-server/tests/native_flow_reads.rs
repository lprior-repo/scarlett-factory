use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use replay_db_rs::{ReplayDb, ToolPaths};
use rig_reqwest::reqwest;
use scarlett_runtime::flow::owner;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

#[path = "native_flow_reads/answer.rs"]
mod answer;

#[path = "native_flow_reads/browser.rs"]
mod browser;

#[path = "native_flow_reads/discovery.rs"]
mod discovery;

#[path = "native_flow_reads/preview.rs"]
mod preview;

#[path = "native_flow_reads/start.rs"]
mod start;

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn request(
    client: &reqwest::Client,
    base: &str,
    path: &str,
) -> anyhow::Result<reqwest::Response> {
    Ok(client
        .get(format!("{base}{path}"))
        .header("sec-fetch-site", "same-origin")
        .send()
        .await?)
}

async fn missing(client: &reqwest::Client, base: &str, path: &str) -> anyhow::Result<()> {
    let response = request(client, base, path).await?;
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND, "{path}");
    let body: Value = response.json().await?;
    assert_eq!(body, json!({"error": "Flow run not found"}));
    Ok(())
}

fn fixture_key() -> String {
    let mut bytes = [0_u8; 32];
    bytes[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    bytes[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

async fn server(
    db: &ReplayDb,
    home: &tempfile::TempDir,
    dist: Option<&std::path::Path>,
) -> anyhow::Result<(Server, reqwest::Client, String)> {
    launch_binary(db, home, dist, std::path::Path::new(env!("CARGO_BIN_EXE_dev"))).await
}

async fn launch_binary(
    db: &ReplayDb,
    home: &tempfile::TempDir,
    dist: Option<&std::path::Path>,
    executable: &std::path::Path,
) -> anyhow::Result<(Server, reqwest::Client, String)> {
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let log = home.path().join("server.log");
    let output = std::fs::File::create(&log)?;
    let mut server = Server(
        Command::new(executable)
            .current_dir(home.path())
            .env_clear()
            .env(
                "PATH",
                std::env::var_os("PATH").ok_or_else(|| anyhow::anyhow!("PATH missing"))?,
            )
            .env("HOME", home.path())
            .env("DATABASE_URL", db.url())
            .env("FACTORY_CREDENTIAL_ENCRYPTION_KEY", fixture_key())
            .env("SCARLETT_SKIP_DOTENV", "true")
            .env("SCARLETT_OFFLINE", "true")
            .env("SCARLETT_AUTO_REFRESH_PROVIDERS", "false")
            .env("SCARLETT_LOCAL_OBSERVABILITY", "1")
            .envs(dist.map(|path| ("SCARLETT_DIOXUS_UI_DIST", path)))
            .env("SCARLETT_LISTEN_ADDRESS", "127.0.0.1")
            .env("PORT", port.to_string())
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output)
            .spawn()?,
    );
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()?;
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if let Some(status) = server.0.try_wait()? {
            anyhow::bail!("server exited before ready ({status}): {}", startup_log(&log));
        }
        if client
            .get(format!("{base}/ready"))
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
        {
            break;
        }
        anyhow::ensure!(Instant::now() < deadline, "server did not become ready: {}", startup_log(&log));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok((server, client, base))
}

fn startup_log(path: &std::path::Path) -> String {
    use std::io::{Read, Seek, SeekFrom};

    let tail = || -> std::io::Result<Vec<u8>> {
        const MAX_LOG_BYTES: u64 = 16 * 1024;
        let mut file = std::fs::File::open(path)?;
        let length = file.metadata()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(MAX_LOG_BYTES)))?;
        let mut bytes = Vec::new();
        file.take(MAX_LOG_BYTES).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    match tail() {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) => format!("could not read {}: {error}", path.display()),
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a staged release from scripts/install-service.sh --stage in SCARLETT_TEST_RELEASE"]
async fn activated_release_serves_its_bundle_until_operator_overrides_it() -> anyhow::Result<()> {
    let staged = std::path::PathBuf::from(std::env::var("SCARLETT_TEST_RELEASE")?);
    let home = tempfile::tempdir()?;
    let root = home.path().join(".local/lib/scarlett-native");
    let release = root.join("release.12345678");
    std::fs::create_dir_all(&root)?;
    let config = home.path().join(".config/scarlett");
    std::fs::create_dir_all(&config)?;
    std::fs::write(config.join("native.env"), "SCARLETT_OFFLINE=true\n")?;
    let copied = Command::new("cp").arg("-a").arg(staged.canonicalize()?).arg(&release).status()?;
    anyhow::ensure!(copied.success(), "release copy failed");
    let installer = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install-service.sh");
    let activated = Command::new("bash").arg(installer).arg("--activate").arg(&release)
        .env("HOME", home.path()).status()?;
    anyhow::ensure!(activated.success(), "release activation failed");
    let executable = root.join("current/scarlett-native");
    assert_eq!(executable.canonicalize()?, release.join("scarlett-native"));
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let custom = home.path().join("custom");
    std::fs::create_dir(&custom)?;
    std::fs::write(custom.join("index.html"), "<main>Operator bundle</main>")?;
    for dist in [None, Some(custom.as_path())] {
        let (process, client, base) = launch_binary(&db, &home, dist, &executable).await?;
        let expected = std::fs::read(dist.map_or_else(|| release.join("ui"), std::path::Path::to_path_buf).join("index.html"))?;
        let page = client.get(format!("{base}/dioxus/")).header("accept", "text/html").send().await?;
        assert_eq!(page.status(), reqwest::StatusCode::OK);
        assert_eq!(page.bytes().await?.as_ref(), expected.as_slice());
        drop(process);
    }
    Ok(())
}

struct Runs {
    project: Uuid,
    other_project: Uuid,
    foreign_project: Uuid,
    run: Uuid,
    foreign_run: Uuid,
}

async fn seed(pool: &PgPool) -> anyhow::Result<Runs> {
    owner::install(pool).await?;
    let project = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    let foreign_project = Uuid::new_v4();
    for (id, org) in [
        (project, "local"),
        (other_project, "local"),
        (foreign_project, "other-org"),
    ] {
        sqlx::query("INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1, $2, 'local', 'Native flow fixture', now(), now())")
            .bind(id)
            .bind(org)
            .execute(pool)
            .await?;
    }
    let source = "nodes: {wait: {step: ask, config: {question: Mounted flow question}}}\n";
    let run = owner::start_yaml(pool, &project.to_string(), "mounted", source, json!({})).await?;
    let foreign_run = owner::start_yaml(
        pool,
        &foreign_project.to_string(),
        "foreign",
        source,
        json!({}),
    )
    .await?;
    Ok(Runs {
        project,
        other_project,
        foreign_project,
        run,
        foreign_run,
    })
}

async fn restarted_run(pool: &PgPool, project: Uuid) -> anyhow::Result<Uuid> {
    let source = "nodes:\n  first: {step: noop, config: {marker: prior-output}, next: {to: second, restart: true}}\n  second: {step: noop, config: {marker: current-output}}\n";
    let run = owner::start_yaml(pool, &project.to_string(), "restart", source, json!({})).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = owner::Owner::new(
        pool.to_owned(),
        "mounted-restart-owner".to_owned(),
        "mounted-restart-machine".to_owned(),
        owner::StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    for _ in 0..6 {
        driver.tick().await?;
        let report = owner::inspect(pool, &project.to_string(), run).await?;
        if report["status"] == "success" {
            assert_eq!(report["execution"], 1);
            let shutdown = tokio_util::sync::CancellationToken::new();
            shutdown.cancel();
            driver.run(shutdown).await?;
            return Ok(run);
        }
    }
    anyhow::bail!("restarted run did not finish")
}

async fn inspect(
    client: &reqwest::Client,
    base: &str,
    pool: &PgPool,
    runs: &Runs,
    path: &str,
) -> anyhow::Result<Value> {
    let response = request(client, base, path).await?;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let report: Value = response.json().await?;
    assert_eq!(report["run_id"], runs.run.to_string());
    assert_eq!(report["project"], runs.project.to_string());
    assert_eq!(report["status"], "running");
    let digest: String =
        sqlx::query_scalar("SELECT encode(graph_digest, 'hex') FROM flow.run WHERE run_id = $1")
            .bind(runs.run)
            .fetch_one(pool)
            .await?;
    assert_eq!(report["digest"], digest);
    Ok(report)
}

async fn diagram(client: &reqwest::Client, base: &str, path: &str) -> anyhow::Result<()> {
    let response = request(client, base, &format!("{path}/diagram")).await?;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response.headers()["content-type"],
        "text/html; charset=utf-8"
    );
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()["x-content-type-options"], "nosniff");
    let html = response.text().await?;
    assert!(html.contains("<svg"));
    assert!(html.contains("wait"));
    Ok(())
}

async fn isolation(
    client: &reqwest::Client,
    base: &str,
    runs: &Runs,
    path: &str,
) -> anyhow::Result<()> {
    let Runs {
        project,
        other_project,
        foreign_project,
        run,
        foreign_run,
    } = runs;
    for suffix in ["", "/diagram"] {
        let target = format!("{path}{suffix}");
        let response = client
            .get(format!("{base}{target}"))
            .header("origin", base)
            .send()
            .await?;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let response = client
            .get(format!("{base}{target}"))
            .header("origin", "https://example.invalid")
            .send()
            .await?;
        assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
        missing(
            &client,
            &base,
            &format!("/api/flow/{other_project}/runs/{run}{suffix}"),
        )
        .await?;
        missing(
            &client,
            &base,
            &format!("/api/flow/{foreign_project}/runs/{foreign_run}{suffix}"),
        )
        .await?;
        missing(
            &client,
            &base,
            &format!("/api/flow/{project}/runs/{}{suffix}", Uuid::new_v4()),
        )
        .await?;
    }
    Ok(())
}

async fn execution_report(
    client: &reqwest::Client,
    base: &str,
    path: &str,
) -> anyhow::Result<Value> {
    let response = request(client, base, path).await?;
    assert_eq!(response.status(), reqwest::StatusCode::OK, "{path}");
    assert_eq!(response.headers()["cache-control"], "no-store");
    Ok(response.json().await?)
}

async fn execution_diagram(
    client: &reqwest::Client,
    base: &str,
    path: &str,
    present: &str,
    absent: &str,
) -> anyhow::Result<()> {
    let response = request(client, base, path).await?;
    assert_eq!(response.status(), reqwest::StatusCode::OK, "{path}");
    assert_eq!(
        response.headers()["content-type"],
        "text/html; charset=utf-8"
    );
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()["x-content-type-options"], "nosniff");
    let html = response.text().await?;
    assert!(html.contains("<svg"));
    assert!(html.contains(present), "missing {present}");
    assert!(!html.contains(absent), "leaked {absent}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn native_execution_reads_replay_history_and_reject_invalid_selection() -> anyhow::Result<()>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (server, client, base) = server(&db, &home, None).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let runs = seed(&pool).await?;
    let run = restarted_run(&pool, runs.project).await?;
    let path = format!("/api/flow/{}/runs/{run}", runs.project);
    let current = execution_report(&client, &base, &path).await?;
    let prior = execution_report(&client, &base, &format!("{path}?execution=0")).await?;
    assert_eq!(current["execution"], 1);
    assert_eq!(prior["execution"], 0);
    for report in [&current, &prior] {
        assert_eq!(report["run_id"], run.to_string());
        assert_eq!(report["project"], runs.project.to_string());
        assert_eq!(report["current_execution"], 1);
        assert_eq!(report["status"], "success");
        assert!(report.get("history_error").is_none());
    }
    assert_eq!(current["outcomes"][0]["node"], "second");
    assert_eq!(prior["outcomes"][0]["node"], "first");
    assert_eq!(
        current["outcomes"][0]["output"],
        json!({"marker": "current-output"})
    );
    assert_eq!(
        prior["outcomes"][0]["output"],
        json!({"marker": "prior-output"})
    );
    assert_ne!(prior["timeline"], current["timeline"]);
    assert_eq!(prior["executions"][0]["records"], prior["next_seq"]);
    assert_eq!(prior["executions"][1]["records"], current["next_seq"]);
    assert_eq!(
        execution_report(&client, &base, &format!("{path}?execution=1")).await?,
        current
    );
    for (query, present, absent) in [
        ("", "current-output", "prior-output"),
        ("?execution=0", "prior-output", "current-output"),
        ("?execution=1", "current-output", "prior-output"),
    ] {
        execution_diagram(
            &client,
            &base,
            &format!("{path}/diagram{query}"),
            present,
            absent,
        )
        .await?;
    }
    for report in [&current, &prior] {
        let execution = report["execution"].as_i64().ok_or_else(|| anyhow::anyhow!("missing execution"))?;
        assert_eq!(execution_report(&client, &base, &format!("{path}/replay?execution={execution}")).await?,
            json!({"execution": execution, "records": report["next_seq"], "finished": true, "status": "success"}));
    }
    for suffix in ["", "/diagram", "/replay"] {
        for query in [
            "execution=-1",
            "execution=no",
            "execution=",
            "execution=2147483648",
            "execution=0&execution=1",
            "unknown=0",
        ] {
            let response = request(&client, &base, &format!("{path}{suffix}?{query}")).await?;
            assert_eq!(
                response.status(),
                reqwest::StatusCode::BAD_REQUEST,
                "{suffix}?{query}"
            );
        }
        missing(&client, &base, &format!("{path}{suffix}?execution=2")).await?;
        missing(
            &client,
            &base,
            &format!(
                "/api/flow/{}/runs/{run}{suffix}?execution=0",
                runs.other_project
            ),
        )
        .await?;
        missing(
            &client,
            &base,
            &format!(
                "/api/flow/{}/runs/{}{suffix}?execution=0",
                runs.foreign_project, runs.foreign_run
            ),
        )
        .await?;
    }
    assert_eq!(execution_report(&client, &base, &path).await?, current);
    assert_eq!(
        execution_report(&client, &base, &format!("{path}?execution=0")).await?,
        prior
    );
    let changed = sqlx::query("UPDATE flow.record SET body = set_byte(body, 0, get_byte(body, 0) # 1) WHERE run_id = $1 AND execution = 0 AND first_seq = 0")
        .bind(run).execute(&pool).await?;
    assert_eq!(changed.rows_affected(), 1);
    let damaged = execution_report(&client, &base, &format!("{path}?execution=0")).await?;
    assert_eq!(damaged["history_error"], "invalid_history");
    assert_eq!(damaged["execution"], 0);
    assert!(damaged.get("outcomes").is_none());
    assert!(damaged.get("timeline").is_none());
    for action in ["diagram", "replay"] {
        let rejected = request(&client, &base, &format!("{path}/{action}?execution=0")).await?;
        assert_eq!(rejected.status(), reqwest::StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(rejected.json::<Value>().await?, json!({"error": "Could not read flow run"}));
    }
    assert_eq!(execution_report(&client, &base, &path).await?, current);
    execution_diagram(
        &client,
        &base,
        &format!("{path}/diagram"),
        "current-output",
        "prior-output",
    )
    .await?;
    pool.close().await;
    drop(server);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn native_flow_reads_are_mounted_authenticated_and_scoped() -> anyhow::Result<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (server, client, base) = server(&db, &home, None).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let runs = seed(&pool).await?;
    let path = format!("/api/flow/{}/runs/{}", runs.project, runs.run);
    let report = inspect(&client, &base, &pool, &runs, &path).await?;
    diagram(&client, &base, &path).await?;
    isolation(&client, &base, &runs, &path).await?;
    let after: Value = request(&client, &base, &path).await?.json().await?;
    assert_eq!(after, report);
    let workflows = request(&client, &base, "/api/workflows?partial=true").await?;
    assert_eq!(workflows.status(), reqwest::StatusCode::OK);
    let workflows: Value = workflows.json().await?;
    let catalog = workflows
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("workflow list must be a JSON object"))?;
    assert!(
        !catalog.contains_key("error"),
        "workflow list returned an error"
    );
    for workflow in catalog.values() {
        assert!(
            workflow.get("name").is_some_and(Value::is_string),
            "workflow DTO requires a string name"
        );
    }
    pool.close().await;
    drop(server);
    Ok(())
}
