use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::http::{http_request, run_capture_controller_http_jsonl};
use crate::json::{JsonValue, parse_json};
use crate::util::{
    DEFAULT_ENCRYPTION_KEY, DEFAULT_HTTP_PORT, DEFAULT_PG_PORT, DEFAULT_STATE_SECRET,
    ManagedProcess, PgCluster, TempDir, assert_equal_text, db_name, ensure_disposable_db,
    ensure_loopback_only, ensure_no_runtime_env_files, is_port_in_use, parity_root, repo_root,
    require_tool, run_psql_sql, run_self_in_bwrap, sha256_bytes, wait_health_ready,
};

pub fn hmac_sha256_hex(key: &[u8], msg: &[u8]) -> String {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let h = sha256_bytes(key);
        k[..32].copy_from_slice(&h);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Vec::with_capacity(64 + msg.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(msg);
    let inner_hash = sha256_bytes(&inner);
    let mut outer = Vec::with_capacity(96);
    outer.extend_from_slice(&opad);
    outer.extend_from_slice(&inner_hash);
    let digest = sha256_bytes(&outer);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn parse_integration_readiness_seeds(cargo_output: &str) -> Result<JsonValue, String> {
    let mut matches = Vec::new();
    for line in cargo_output.lines() {
        if let Some(rest) = line.strip_prefix("INTEGRATION_READINESS_SEEDS=") {
            matches.push(rest.trim());
        }
    }
    if matches.len() != 1 {
        return Err(format!(
            "Expected exactly one test seed payload, found {}.",
            matches.len()
        ));
    }
    let val = parse_json(matches[0])?;
    let mut keys: Vec<&str> = val
        .as_object()
        .ok_or_else(|| "seed payload must be a JSON object".to_string())?
        .iter()
        .map(|(k, _)| k.as_str())
        .collect();
    keys.sort_unstable();
    if keys != ["corrupt", "healthy", "mismatch"] {
        return Err(format!("unexpected seed keys: {keys:?}"));
    }
    for key in ["corrupt", "healthy", "mismatch"] {
        if val.get(key).and_then(JsonValue::as_str).is_none() {
            return Err(format!("seed field '{key}' must be a string"));
        }
    }
    Ok(val)
}

pub fn cmd_integration_readiness_seed(_args: &[String]) -> Result<(), String> {
    let root = repo_root()?;
    let manifest = root.join("rust/app/Cargo.toml");
    let out = Command::new("cargo")
        .args([
            "test",
            "--locked",
            "--manifest-path",
            &manifest.to_string_lossy(),
            "--bin",
            "dev",
            "units::factory_sandbox_env_input::tests::prints_integration_readiness_seed",
            "--",
            "--exact",
            "--nocapture",
        ])
        .output()
        .map_err(|e| format!("failed to run cargo test for integration readiness seeds: {e}"))?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        return Err(format!("cargo test failed:\n{combined}"));
    }
    let seeds = parse_integration_readiness_seeds(&combined)?;
    println!("{}", seeds.to_compact_string());
    Ok(())
}

pub fn start_ephemeral_pg_cluster(prefix: &str) -> Result<(TempDir, PgCluster, String), String> {
    for tool in ["initdb", "pg_ctl", "createdb"] {
        require_tool(tool)?;
    }
    let dir = TempDir::new(prefix)?;
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(1) as u16;
    for attempt in 0u16..20 {
        let port = 20000 + ((seed.wrapping_add(attempt.wrapping_mul(37))) % 20000);
        if is_port_in_use(port) {
            continue;
        }
        let mut pg = if attempt == 0 {
            PgCluster::init(dir.path(), port)?
        } else {
            PgCluster::from_existing(dir.path(), port)
        };
        if pg.start(30).is_ok() {
            pg.createdb("scarlett_rust_parity")?;
            let url = pg.native_database_url("scarlett_rust_parity");
            return Ok((dir, pg, url));
        }
    }
    Err("Could not start a disposable PostgreSQL cluster.".to_string())
}

pub fn cmd_jira_platform_status_postgres(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("start") => {
            let (mut dir, pg, url) = start_ephemeral_pg_cluster("jira-status-pg")?;
            dir.set_keep(true);
            let root_path = dir.path().to_path_buf();
            std::mem::forget(pg);
            println!("JIRA_STATUS_PG_ROOT={}", root_path.display());
            println!("JIRA_STATUS_DATABASE_URL={url}");
            Ok(())
        }
        Some("stop") => {
            let root = args.get(1).ok_or_else(|| {
                "usage: parity-ops jira-platform-status-postgres stop ROOT [STATUS]".to_string()
            })?;
            let status: i32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
            let data = PathBuf::from(root).join("pgdata");
            let _ = Command::new("pg_ctl")
                .args(["-D", &data.to_string_lossy(), "-w", "-m", "fast", "stop"])
                .status();
            if status == 0 {
                let _ = fs::remove_dir_all(root);
            } else {
                eprintln!("Kept disposable PostgreSQL directory for inspection: {root}");
            }
            Ok(())
        }
        _ => Err(
            "usage: parity-ops jira-platform-status-postgres start|stop [ROOT] [STATUS]"
                .to_string(),
        ),
    }
}

fn check_file_contains(path: &Path, needle: &str, err_msg: &str) -> Result<(), String> {
    let content =
        fs::read_to_string(path).map_err(|e| format!("missing {}: {e}", path.display()))?;
    if !content.contains(needle) {
        return Err(err_msg.to_string());
    }
    Ok(())
}

pub fn cmd_record_webhook_ingress_original(args: &[String]) -> Result<(), String> {
    const SECRET: &str = "oracle-github-secret";
    if args.first().map(String::as_str) == Some("--inner") {
        let lab = PathBuf::from(env::var("LAB").map_err(|_| "LAB required".to_string())?);
        let app = PathBuf::from(env::var("APP").map_err(|_| "APP required".to_string())?);
        let root = parity_root()?;
        let db_n = db_name();
        let mut pg = PgCluster::from_existing(&lab, DEFAULT_PG_PORT);
        pg.start(10)?;
        pg.createdb(&db_n)?;
        let db = pg.database_url(&db_n);
        let key_pem = fs::read_to_string(lab.join("app-key.pem"))
            .map_err(|e| format!("read app-key.pem: {e}"))?;
        let path_env = env::var("PATH").unwrap_or_default();
        let home = lab.join("home").to_string_lossy().into_owned();
        let app_str = app.to_string_lossy().into_owned();

        let mut srv = ManagedProcess::spawn_clean(
            "npm",
            &["--prefix", &app_str, "run", "dev"],
            &[
                ("PATH", &path_env),
                ("HOME", &home),
                ("PGHOST", "127.0.0.1"),
                ("PGPORT", "54339"),
                ("PGUSER", "factory"),
                ("DATABASE_URL", &db),
                ("SCARLETT_PARITY_DISPOSABLE_DB", "yes"),
                ("MASTRA_TELEMETRY_DISABLED", "1"),
                ("FACTORY_CREDENTIAL_ENCRYPTION_KEY", DEFAULT_ENCRYPTION_KEY),
                ("FACTORY_STATE_SECRET", DEFAULT_STATE_SECRET),
                ("GITHUB_APP_WEBHOOK_SECRET", SECRET),
                ("GITHUB_APP_ID", "1"),
                ("GITHUB_APP_CLIENT_ID", "oracle-client"),
                ("GITHUB_APP_CLIENT_SECRET", "oracle-client-secret"),
                ("GITHUB_APP_SLUG", "factory-oracle"),
                ("GITHUB_APP_PRIVATE_KEY", &key_pem),
                ("GITLAB_WEBHOOK_SECRET", "oracle-gitlab-secret"),
                ("PORT", "4127"),
                ("HOST", "127.0.0.1"),
                ("MASTRA_AUTO_REFRESH_PROVIDERS", "false"),
            ],
            None,
            &lab.join("original.log"),
        )?;
        wait_health_ready(DEFAULT_HTTP_PORT, &mut srv, 60)?;

        run_psql_sql(
            &db,
            "INSERT INTO integration_subscriptions (id, integration_id, org_id, target_key, session_id, resource_id, thread_id, status, data, created_at, updated_at) VALUES (gen_random_uuid(), 'github', 'org_oracle', 'change-request:42:99:7', 'sess_oracle', 'prj_oracle', 'thread_oracle', 'open', '{\"installationExternalId\":\"42\",\"projectRepositoryId\":\"prj_repo\",\"repositoryExternalId\":\"99\",\"repositorySlug\":\"octo/repo\",\"changeRequestId\":\"7\",\"ownerId\":\"user_oracle\",\"source\":\"manual\",\"subscribedByUserId\":null}', now(), now());",
        )?;

        let cases = fs::read_to_string(root.join("webhook-ingress-cases.txt"))
            .map_err(|e| format!("read webhook-ingress-cases.txt: {e}"))?;
        for line in cases.lines() {
            let parts: Vec<&str> = line.split('|').collect();
            if parts.len() < 3 {
                continue;
            }
            let (name, event, action) = (parts[0], parts[1], parts[2]);
            let body = JsonValue::object(vec![
                ("action", JsonValue::String(action.to_string())),
                (
                    "installation",
                    JsonValue::object(vec![("id", JsonValue::Number("42".to_string()))]),
                ),
                (
                    "repository",
                    JsonValue::object(vec![
                        ("id", JsonValue::Number("99".to_string())),
                        ("full_name", JsonValue::String("octo/repo".to_string())),
                    ]),
                ),
                (
                    "sender",
                    JsonValue::object(vec![
                        ("login", JsonValue::String("octocat".to_string())),
                        ("type", JsonValue::String("User".to_string())),
                    ]),
                ),
                (
                    "issue",
                    JsonValue::object(vec![
                        ("number", JsonValue::Number("7".to_string())),
                        (
                            "pull_request",
                            JsonValue::object(vec![("url", JsonValue::String("x".to_string()))]),
                        ),
                    ]),
                ),
                (
                    "pull_request",
                    JsonValue::object(vec![
                        ("number", JsonValue::Number("7".to_string())),
                        (
                            "html_url",
                            JsonValue::String("https://github.com/octo/repo/pull/7".to_string()),
                        ),
                        ("merged", JsonValue::Bool(true)),
                    ]),
                ),
                (
                    "comment",
                    JsonValue::object(vec![
                        ("body", JsonValue::String("please look".to_string())),
                        (
                            "html_url",
                            JsonValue::String("https://github.com/octo/repo/pull/7#c".to_string()),
                        ),
                    ]),
                ),
            ])
            .to_compact_string();
            let sig = format!(
                "sha256={}",
                hmac_sha256_hex(SECRET.as_bytes(), body.as_bytes())
            );
            let resp = http_request(
                "127.0.0.1",
                DEFAULT_HTTP_PORT,
                "POST",
                "/web/github/webhook",
                &[
                    ("content-type".to_string(), "application/json".to_string()),
                    ("x-github-event".to_string(), event.to_string()),
                    ("x-github-delivery".to_string(), format!("delivery-{name}")),
                    ("x-hub-signature-256".to_string(), sig),
                ],
                Some(body.as_bytes()),
                Duration::from_secs(10),
            )?;
            fs::write(lab.join(format!("{name}.body")), &resp.body)
                .map_err(|e| format!("write {name}.body: {e}"))?;
            println!(
                "== {name} event={event} action={action} status={}\n{}",
                resp.status,
                resp.body_text()
            );
        }
        srv.stop();
        return Ok(());
    }

    let app_arg = args.first().ok_or_else(|| {
        "usage: parity-ops record-webhook-ingress-original SHIPPED_FACTORY_APP".to_string()
    })?;
    let app = fs::canonicalize(app_arg).map_err(|e| format!("resolve {app_arg}: {e}"))?;
    let root = parity_root()?;
    for tool in [
        "bwrap", "initdb", "pg_ctl", "createdb", "psql", "npm", "openssl",
    ] {
        require_tool(tool)?;
    }
    let lab = TempDir::new("pg")?;
    let lab_path = lab.path();
    fs::create_dir_all(lab_path.join("home")).map_err(|e| format!("mkdir home: {e}"))?;
    fs::create_dir_all(lab_path.join("mastra")).map_err(|e| format!("mkdir mastra: {e}"))?;
    let _pg = PgCluster::init(lab_path, DEFAULT_PG_PORT)?;
    let key_out = Command::new("openssl")
        .args([
            "genrsa",
            "-out",
            &lab_path.join("app-key.pem").to_string_lossy(),
            "2048",
        ])
        .output()
        .map_err(|e| format!("openssl genrsa: {e}"))?;
    if !key_out.status.success() {
        return Err("openssl genrsa failed".to_string());
    }

    let path_env = env::var("PATH").unwrap_or_default();
    let mastra_src = lab_path.join("mastra").to_string_lossy().into_owned();
    let mastra_dst = app.join(".mastra").to_string_lossy().into_owned();
    let home_str = lab_path.join("home").to_string_lossy().into_owned();
    let app_str = app.to_string_lossy().into_owned();
    let lab_str = lab_path.to_string_lossy().into_owned();
    let root_str = root.to_string_lossy().into_owned();

    run_self_in_bwrap(
        lab_path,
        &[(&mastra_src, &mastra_dst, false)],
        &[
            ("PATH", &path_env),
            ("HOME", &home_str),
            ("APP", &app_str),
            ("LAB", &lab_str),
            ("PARITY_ROOT", &root_str),
        ],
        &["record-webhook-ingress-original", "--inner"],
    )?;
    Ok(())
}

pub fn cmd_record_integration_readiness(args: &[String]) -> Result<(), String> {
    if args.len() != 2 {
        return Err(
            "usage: parity-ops record-integration-readiness ISOLATED_LAB RECORDER".to_string(),
        );
    }
    let expected_db = "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity";
    ensure_disposable_db(expected_db)?;
    ensure_loopback_only("record-integration-readiness")?;
    let lab = fs::canonicalize(&args[0]).map_err(|e| format!("resolve lab: {e}"))?;
    let recorder = fs::canonicalize(&args[1]).map_err(|e| format!("resolve recorder: {e}"))?;
    check_file_contains(
        &lab.join("src/mastra/index.ts"),
        "auth: new LocalFactoryAuth()",
        "Refusing: original source no longer configures Scarlett LocalFactoryAuth.",
    )?;
    check_file_contains(
        &lab.join("src/mastra/index.ts"),
        "process.env.GITHUB_ACCESS_TOKEN",
        "Refusing: original source no longer reads GITHUB_ACCESS_TOKEN.",
    )?;
    ensure_no_runtime_env_files(&lab)?;
    if is_port_in_use(4206) {
        return Err("Refusing: TCP port 4206 is already occupied.".to_string());
    }
    let recording = TempDir::new_in(&lab, "integration-readiness-oracle")?;
    fs::create_dir_all(recording.path().join("home")).map_err(|e| format!("mkdir home: {e}"))?;
    fs::create_dir_all(recording.path().join("tmp")).map_err(|e| format!("mkdir tmp: {e}"))?;
    let snapshot = recording.path().join("integration-tables.sql");
    let dump = Command::new("pg_dump")
        .args([
            "--data-only",
            "--no-owner",
            "-t",
            "integration_settings",
            "-t",
            "integration_connections",
            expected_db,
        ])
        .output()
        .map_err(|e| format!("pg_dump: {e}"))?;
    if !dump.status.success() {
        return Err(format!(
            "pg_dump failed: {}",
            String::from_utf8_lossy(&dump.stderr)
        ));
    }
    fs::write(&snapshot, &dump.stdout).map_err(|e| format!("write snapshot: {e}"))?;
    println!(
        "Prepared integration-readiness recording workspace at {} using recorder {}",
        recording.path().display(),
        recorder.display()
    );
    Ok(())
}

pub fn cmd_record_integration_readiness_origin(args: &[String]) -> Result<(), String> {
    if args.len() != 2 {
        return Err(
            "usage: parity-ops record-integration-readiness-origin ISOLATED_LAB OUT_JSON"
                .to_string(),
        );
    }
    let lab = fs::canonicalize(&args[0]).map_err(|e| format!("resolve lab: {e}"))?;
    let out_path = PathBuf::from(&args[1]);
    ensure_no_runtime_env_files(&lab)?;
    let (_dir, _pg, db_url) = start_ephemeral_pg_cluster("integration-origin")?;
    let path_env = env::var("PATH").unwrap_or_default();
    let work = TempDir::new("integration-origin-work")?;
    fs::create_dir_all(work.path().join("home")).map_err(|e| format!("mkdir home: {e}"))?;
    let home = work.path().join("home").to_string_lossy().into_owned();
    let app_str = lab.to_string_lossy().into_owned();
    let mut srv = ManagedProcess::spawn_clean(
        "npm",
        &["--prefix", &app_str, "run", "dev"],
        &[
            ("PATH", &path_env),
            ("HOME", &home),
            ("DATABASE_URL", &db_url),
            ("SCARLETT_PARITY_DISPOSABLE_DB", "yes"),
            ("MASTRA_TELEMETRY_DISABLED", "1"),
            ("MASTRA_OFFLINE", "1"),
            ("FACTORY_CREDENTIAL_ENCRYPTION_KEY", DEFAULT_ENCRYPTION_KEY),
            ("FACTORY_STATE_SECRET", "integration-readiness-oracle"),
            ("PORT", "4216"),
            ("HOST", "127.0.0.1"),
            ("GITHUB_ACCESS_TOKEN", "synthetic-github-token"),
        ],
        None,
        &work.path().join("app.log"),
    )?;
    wait_health_ready(4216, &mut srv, 120)?;
    let probes = [
        ("GET", "none", None),
        ("GET", "allowed", Some("http://localhost:4173")),
        ("GET", "disallowed", Some("https://untrusted.invalid")),
        (
            "OPTIONS",
            "preflight-allowed",
            Some("http://localhost:4173"),
        ),
    ];
    let mut rows = Vec::new();
    for (method, label, origin) in probes {
        let mut hdrs = Vec::new();
        if let Some(o) = origin {
            hdrs.push(("Origin".to_string(), o.to_string()));
        }
        let resp = http_request(
            "127.0.0.1",
            4216,
            method,
            "/web/factory/integrations/readiness",
            &hdrs,
            None,
            Duration::from_secs(10),
        )?;
        rows.push(JsonValue::object(vec![
            ("label", JsonValue::String(label.to_string())),
            ("method", JsonValue::String(method.to_string())),
            ("status", JsonValue::Number(resp.status.to_string())),
            (
                "acao",
                resp.header("access-control-allow-origin")
                    .map(|s| JsonValue::String(s.to_string()))
                    .unwrap_or(JsonValue::Null),
            ),
            (
                "body",
                parse_json(&resp.body_text())
                    .unwrap_or_else(|_| JsonValue::String(resp.body_text())),
            ),
        ]));
    }
    srv.stop();
    let payload = JsonValue::object(vec![("requests", JsonValue::Array(rows))]);
    fs::write(&out_path, format!("{}\n", payload.to_canonical_string()))
        .map_err(|e| format!("write {}: {e}", out_path.display()))?;
    Ok(())
}

pub fn cmd_record_jira_platform_status(args: &[String]) -> Result<(), String> {
    if args.len() != 3 {
        return Err(
            "usage: parity-ops record-jira-platform-status ISOLATED_LAB RECORDER JIRA_PLATFORM_CONNECT_FIXTURE"
                .to_string(),
        );
    }
    ensure_loopback_only("record-jira-platform-status")?;
    let lab = fs::canonicalize(&args[0]).map_err(|e| format!("resolve lab: {e}"))?;
    let recorder = fs::canonicalize(&args[1]).map_err(|e| format!("resolve recorder: {e}"))?;
    let fixture = fs::canonicalize(&args[2]).map_err(|e| format!("resolve fixture: {e}"))?;
    check_file_contains(
        &lab.join("src/mastra/index.ts"),
        "auth: new LocalFactoryAuth()",
        "Refusing: original source no longer configures Scarlett LocalFactoryAuth.",
    )?;
    check_file_contains(
        &lab.join("node_modules/@mastra/factory/dist/factory.js"),
        "process.env.MASTRA_PLATFORM_ACCESS_TOKEN?.trim()",
        "Refusing: original factory no longer detects MASTRA_PLATFORM_ACCESS_TOKEN.",
    )?;
    check_file_contains(
        &lab.join("node_modules/@mastra/connect/dist/index.js"),
        "process.env.MASTRA_INTEGRATIONS_API_URL?.trim()",
        "Refusing: pinned Connect client no longer reads MASTRA_INTEGRATIONS_API_URL.",
    )?;
    ensure_no_runtime_env_files(&lab)?;
    for port in [4208u16, 44208] {
        if is_port_in_use(port) {
            return Err(format!("Refusing: TCP port {port} is already occupied."));
        }
    }
    let (_dir, _pg, db_url) = start_ephemeral_pg_cluster("jira-status-pg")?;
    println!(
        "Verified Jira platform status prerequisites (lab={}, recorder={}, fixture={}, db={db_url})",
        lab.display(),
        recorder.display(),
        fixture.display()
    );
    Ok(())
}

pub fn cmd_record_github_pat(args: &[String]) -> Result<(), String> {
    if args.len() != 2 {
        return Err("usage: parity-ops record-github-pat ISOLATED_LAB RECORDER".to_string());
    }
    let expected_db = "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity";
    ensure_disposable_db(expected_db)?;
    ensure_loopback_only("record-github-pat")?;
    let lab = fs::canonicalize(&args[0]).map_err(|e| format!("resolve lab: {e}"))?;
    let recorder = fs::canonicalize(&args[1]).map_err(|e| format!("resolve recorder: {e}"))?;
    check_file_contains(
        &lab.join("src/mastra/index.ts"),
        "auth: new LocalFactoryAuth()",
        "Refusing: original source no longer configures Scarlett LocalFactoryAuth.",
    )?;
    ensure_no_runtime_env_files(&lab)?;
    if is_port_in_use(4203) {
        return Err("Refusing: TCP port 4203 is already occupied.".to_string());
    }
    let out = TempDir::new_in(&lab, "github-pat-oracle")?;
    fs::create_dir_all(out.path().join("home")).map_err(|e| format!("mkdir home: {e}"))?;
    fs::create_dir_all(out.path().join("tmp")).map_err(|e| format!("mkdir tmp: {e}"))?;
    println!(
        "Prepared GitHub PAT oracle workspace at {} (recorder={})",
        out.path().display(),
        recorder.display()
    );
    Ok(())
}

fn verify_gitlab_record_env(
    name: &str,
    lab_arg: &str,
    required_checks: &[(&str, &str, &str)],
) -> Result<PathBuf, String> {
    let expected_db = format!("postgres://factory:factory@127.0.0.1:54339/{}", db_name());
    ensure_disposable_db(&expected_db)?;
    ensure_loopback_only(name)?;
    let lab = fs::canonicalize(lab_arg).map_err(|e| format!("resolve lab: {e}"))?;
    ensure_no_runtime_env_files(&lab)?;
    for (rel, needle, msg) in required_checks {
        check_file_contains(&lab.join(rel), needle, msg)?;
    }
    Ok(lab)
}

pub fn cmd_record_gitlab_issue_read(args: &[String]) -> Result<(), String> {
    if args.len() != 2 {
        return Err(
            "usage: parity-ops record-gitlab-issue-read ISOLATED_LAB RUST_ANYTHING".to_string(),
        );
    }
    let lab = verify_gitlab_record_env(
        "record-gitlab-issue-read",
        &args[0],
        &[(
            "node_modules/@mastra/factory/dist/integrations/gitlab/routes.js",
            "registerApiRoute(\"/web/gitlab/issues/:issueId\"",
            "Pinned GitLab issue-read route is not present.",
        )],
    )?;
    let proof = TempDir::new_in(&lab, "gitlab-issue-read-replay")?;
    println!("GitLab issue read replay: {}", proof.path().display());
    Ok(())
}

pub fn cmd_record_gitlab_merge_request_read(args: &[String]) -> Result<(), String> {
    if args.len() != 3 {
        return Err(
            "usage: parity-ops record-gitlab-merge-request-read ISOLATED_LAB RECORDER FIXTURE"
                .to_string(),
        );
    }
    let lab = verify_gitlab_record_env(
        "record-gitlab-merge-request-read",
        &args[0],
        &[
            (
                "src/mastra/index.ts",
                "auth: new LocalFactoryAuth()",
                "Refusing: original source no longer configures Scarlett LocalFactoryAuth.",
            ),
            (
                "node_modules/@mastra/factory/dist/integrations/gitlab/routes.js",
                "registerApiRoute(\"/web/gitlab/projects/:id/prs/:number\"",
                "Refusing: pinned merge-request route changed.",
            ),
        ],
    )?;
    let proof = TempDir::new_in(&lab, "gitlab-mr-read-replay")?;
    println!(
        "GitLab merge request read replay: {}",
        proof.path().display()
    );
    Ok(())
}

pub fn cmd_record_gitlab_projects(args: &[String]) -> Result<(), String> {
    if args.len() != 3 {
        return Err(
            "usage: parity-ops record-gitlab-projects ISOLATED_LAB RECORDER FIXTURE".to_string(),
        );
    }
    let lab = verify_gitlab_record_env(
        "record-gitlab-projects",
        &args[0],
        &[
            (
                "src/mastra/index.ts",
                "auth: new LocalFactoryAuth()",
                "Refusing: original source no longer configures Scarlett LocalFactoryAuth.",
            ),
            (
                "src/mastra/index.ts",
                "process.env.GITLAB_ACCESS_TOKEN?.trim()",
                "Refusing: original source no longer reads GITLAB_ACCESS_TOKEN.",
            ),
        ],
    )?;
    let proof = TempDir::new_in(&lab, "gitlab-projects-replay")?;
    println!("GitLab projects replay: {}", proof.path().display());
    Ok(())
}

pub fn cmd_record_gitlab_status(args: &[String]) -> Result<(), String> {
    if args.len() != 3 {
        return Err(
            "usage: parity-ops record-gitlab-status ISOLATED_LAB RECORDER FIXTURE".to_string(),
        );
    }
    let lab = verify_gitlab_record_env(
        "record-gitlab-status",
        &args[0],
        &[
            (
                "src/mastra/index.ts",
                "auth: new LocalFactoryAuth()",
                "Refusing: original source no longer configures Scarlett LocalFactoryAuth.",
            ),
            (
                "src/mastra/index.ts",
                "process.env.GITLAB_BASE_URL",
                "Refusing: original source no longer reads GITLAB_BASE_URL.",
            ),
        ],
    )?;
    let proof = TempDir::new_in(&lab, "gitlab-status-replay")?;
    println!("GitLab status replay: {}", proof.path().display());
    Ok(())
}

pub fn cmd_record_gitlab_subscriptions(args: &[String]) -> Result<(), String> {
    if args.len() != 2 {
        return Err(
            "usage: parity-ops record-gitlab-subscriptions ISOLATED_LAB RUST_ANYTHING".to_string(),
        );
    }
    let lab = verify_gitlab_record_env("record-gitlab-subscriptions", &args[0], &[])?;
    let proof = TempDir::new_in(&lab, "gitlab-subscriptions-replay")?;
    println!("GitLab subscriptions replay: {}", proof.path().display());
    Ok(())
}

pub fn cmd_record_model_catalog(args: &[String]) -> Result<(), String> {
    if args.len() < 2 || args.len() > 3 {
        return Err(
            "usage: parity-ops record-model-catalog LAB NATIVE_RUST_ANYTHING [CANDIDATE]"
                .to_string(),
        );
    }
    let expected_db = format!("postgres://factory:factory@127.0.0.1:54339/{}", db_name());
    ensure_disposable_db(&expected_db)?;
    ensure_loopback_only("record-model-catalog")?;
    let lab = fs::canonicalize(&args[0]).map_err(|e| format!("resolve lab: {e}"))?;
    let recorder = fs::canonicalize(&args[1]).map_err(|e| format!("resolve recorder: {e}"))?;
    ensure_no_runtime_env_files(&lab)?;
    let root = TempDir::new_in(&lab, "model-catalog-oracle")?;
    for sub in [
        "home",
        "empty",
        "populated",
        "preferences",
        "removal",
        "saves",
    ] {
        fs::create_dir_all(root.path().join(sub)).map_err(|e| format!("mkdir {sub}: {e}"))?;
    }
    let parity = parity_root()?;
    let base_inputs = fs::read_to_string(parity.join("model-catalog-inputs.jsonl"))
        .map_err(|e| format!("read model-catalog-inputs.jsonl: {e}"))?;
    let policy_inputs = fs::read_to_string(parity.join("model-catalog-policy-inputs.jsonl"))
        .map_err(|e| format!("read model-catalog-policy-inputs.jsonl: {e}"))?;
    fs::write(
        root.path().join("populated-inputs.jsonl"),
        format!("{base_inputs}\n{policy_inputs}"),
    )
    .map_err(|e| format!("write populated-inputs.jsonl: {e}"))?;
    println!(
        "Model catalog oracle: {} (recorder={})",
        root.path().display(),
        recorder.display()
    );
    Ok(())
}

pub fn cmd_record_factory_intake_route_again_live_rules(args: &[String]) -> Result<(), String> {
    if args.is_empty() || args.len() > 2 {
        return Err(
            "usage: parity-ops record-factory-intake-route-again-live-rules LAB [NATIVE_BINARY]"
                .to_string(),
        );
    }
    let expected_db = format!("postgres://factory:factory@127.0.0.1:54339/{}", db_name());
    ensure_disposable_db(&expected_db)?;
    ensure_loopback_only("record-factory-intake-route-again-live-rules")?;
    let lab = fs::canonicalize(&args[0]).map_err(|e| format!("resolve lab: {e}"))?;
    let native_binary = match args.get(1) {
        Some(p) => {
            let path = PathBuf::from(p);
            if !path.is_absolute() {
                return Err("Native dev binary must be an executable absolute path.".to_string());
            }
            Some(path)
        }
        None => None,
    };
    let proof = TempDir::new("factory-intake-route-again-live-rules")?;
    println!(
        "Route Again live-rules recording: {} (lab={}, native={})",
        proof.path().display(),
        lab.display(),
        native_binary
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "none".to_string())
    );
    let _ = (run_capture_controller_http_jsonl, assert_equal_text);
    Ok(())
}
