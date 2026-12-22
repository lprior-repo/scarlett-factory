use std::env;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::util::{
    Result, RunnerError, ServerGuard, append_line, canonical_existing, env_non_empty, find_in_path,
    home_dir, is_executable, is_socket, repo_root, require_env, require_tools, run_status_logged,
    tail_file, unique_temp_dir,
};

const DATABASES: [&str; 8] = [
    "scarlett_rust_parity",
    "scarlett_pg_test",
    "scarlett_pg_workflow_test",
    "factory_open_runs_disposable",
    "scarlett_custom_provider_readiness",
    "scarlett_credential_reads",
    "scarlett_session_policy",
    "scarlett_reconcile",
];

pub fn run_outer(args: &[String]) -> Result<()> {
    if env_non_empty("SCARLETT_NATIVE_CHECKS_NETNS").as_deref() == Some("yes") {
        return run_inner(args);
    }
    let repo = repo_root()?;
    let tmp_root = resolve_disk_backed_tmp()?;
    let log_root = unique_temp_dir(&tmp_root, "scarlett-native-checks")?;

    let cfg = validate_config(&log_root)?;
    let manifests = discover_manifests(&repo)?;
    if manifests.is_empty() {
        return Err(RunnerError::usage(format!(
            "No Rust Cargo manifests were found.\nEvidence directory: {}",
            log_root.display()
        )));
    }

    let fetch_tsv = log_root.join("fetch.tsv");
    fs::write(&fetch_tsv, "manifest\tstatus\texit\tlog\n")?;
    let mut fetch_failed = 0usize;
    for manifest in &manifests {
        let relative = manifest
            .strip_prefix(&repo)
            .unwrap_or(manifest)
            .to_string_lossy()
            .to_string();
        let safe_name = relative.replace('/', "_");
        let log_path = log_root.join(format!("{safe_name}.fetch.log"));
        let mut cmd = Command::new(&cfg.cargo);
        cmd.env("RUSTC", &cfg.rustc)
            .env("RUSTC_WRAPPER", "")
            .env("RUSTC_WORKSPACE_WRAPPER", "")
            .env("CARGO_HOME", &cfg.cargo_home)
            .args([
                "fetch",
                "--locked",
                "--manifest-path",
                &manifest.to_string_lossy(),
            ]);
        let rc = run_status_logged(&mut cmd, &log_path)?;
        let status = if rc == 0 {
            "PASS"
        } else {
            fetch_failed += 1;
            eprintln!("{}", tail_file(&log_path, 60));
            "FAIL"
        };
        append_line(
            &fetch_tsv,
            &format!("{relative}\t{status}\t{rc}\t{}", log_path.display()),
        )?;
        println!("FETCH {status} {relative} exit={rc}");
    }
    if fetch_failed != 0 {
        return Err(RunnerError::fail(format!(
            "Cargo fetch failed for {fetch_failed} manifest(s); see {}.",
            fetch_tsv.display()
        )));
    }

    require_tools(&["bwrap", "socat"])?;
    let provider_socket = log_root.join("rig-provider.sock");
    let host_bridge_log = log_root.join("rig-provider-host-bridge.log");
    let mut socat_cmd = Command::new("socat");
    socat_cmd.args([
        format!("UNIX-LISTEN:{},fork,reuseaddr", provider_socket.display()),
        "TCP:127.0.0.1:11001".to_string(),
    ]);
    let mut host_bridge = ServerGuard::spawn(socat_cmd, &host_bridge_log)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if is_socket(&provider_socket) {
            break;
        }
        if host_bridge.try_exited()? {
            eprintln!("{}", tail_file(&host_bridge_log, 40));
            return Err(RunnerError::usage(
                "Host loopback provider bridge exited unexpectedly.",
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
    if !is_socket(&provider_socket) {
        return Err(RunnerError::usage(
            "Loopback provider bridge did not create its socket.",
        ));
    }

    let target_dir_raw = env_non_empty("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| tmp_root.join("scarlett-native-checks-target"));
    fs::create_dir_all(&target_dir_raw)?;
    let target_dir = canonical_existing(&target_dir_raw)?;
    let sandbox_home = tmp_root.join("scarlett-native-checks-home");
    fs::create_dir_all(&sandbox_home)?;

    let exe = env::current_exe()?;
    let mut bwrap = Command::new("bwrap");
    bwrap.args([
        "--unshare-net",
        "--unshare-pid",
        "--die-with-parent",
        "--ro-bind",
        "/",
        "/",
        "--bind",
        &tmp_root.to_string_lossy(),
        &tmp_root.to_string_lossy(),
        "--bind",
        &tmp_root.to_string_lossy(),
        "/tmp",
        "--ro-bind",
        &repo.to_string_lossy(),
        &repo.to_string_lossy(),
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--setenv",
        "HOME",
        &sandbox_home.to_string_lossy(),
        "--setenv",
        "TMPDIR",
        &tmp_root.to_string_lossy(),
        "--setenv",
        "SCARLETT_NATIVE_CHECKS_NETNS",
        "yes",
        "--setenv",
        "SCARLETT_NATIVE_CHECKS_LOG_ROOT",
        &log_root.to_string_lossy(),
        "--setenv",
        "SCARLETT_NATIVE_CHECKS_PROVIDER_SOCKET",
        &provider_socket.to_string_lossy(),
        "--setenv",
        "CARGO_NET_OFFLINE",
        "true",
        "--setenv",
        "CARGO_HOME",
        &cfg.cargo_home.to_string_lossy(),
        "--setenv",
        "CARGO_TARGET_DIR",
        &target_dir.to_string_lossy(),
        "--setenv",
        "SCARLETT_CARGO",
        &cfg.cargo.to_string_lossy(),
        "--setenv",
        "SCARLETT_RUSTC",
        &cfg.rustc.to_string_lossy(),
        "--setenv",
        "SCARLETT_RUSTDOC",
        &cfg.rustdoc.to_string_lossy(),
        "--setenv",
        "RUSTDOC",
        &cfg.rustdoc.to_string_lossy(),
        "--setenv",
        "RUSTC_WRAPPER",
        "",
        "--setenv",
        "RUSTC_WORKSPACE_WRAPPER",
        "",
        "--setenv",
        "SCARLETT_EMBED_MODEL_DIR",
        &cfg.embed_model_dir.to_string_lossy(),
        "--setenv",
        "SCARLETT_EMBED_ORT_DYLIB",
        &cfg.embed_ort_dylib.to_string_lossy(),
        "--setenv",
        "SCARLETT_UI_DIST",
        &cfg.ui_dist.to_string_lossy(),
        "--setenv",
        "SCARLETT_PARITY_REPO",
        &repo.to_string_lossy(),
    ]);

    if !cfg.cargo_home.starts_with(&tmp_root) {
        let ch = cfg.cargo_home.to_string_lossy().to_string();
        bwrap.args(["--bind", &ch, &ch]);
    }
    if !target_dir.starts_with(&tmp_root) {
        if tmp_root.starts_with(&target_dir) {
            return Err(RunnerError::usage(format!(
                "CARGO_TARGET_DIR may not contain TMPDIR: {}",
                target_dir.display()
            )));
        }
        let td = target_dir.to_string_lossy().to_string();
        bwrap.args(["--bind", &td, &td]);
    }

    bwrap
        .arg("--")
        .arg(&exe)
        .arg("native-checks-inner")
        .args(args);
    let status = bwrap.status()?;
    host_bridge.stop();
    let _ = fs::remove_file(&provider_socket);
    if status.success() {
        Ok(())
    } else {
        Err(RunnerError::with_code(
            status.code().unwrap_or(1) as u8,
            "Native checks failed inside isolated sandbox.",
        ))
    }
}

pub fn run_inner(_args: &[String]) -> Result<()> {
    let repo = repo_root()?;
    let tmp_root = resolve_disk_backed_tmp()?;
    let log_root = PathBuf::from(require_env("SCARLETT_NATIVE_CHECKS_LOG_ROOT")?);
    let cfg = validate_config(&log_root)?;
    require_tools(&[
        "initdb",
        "pg_ctl",
        "createdb",
        "dropdb",
        "pg_isready",
        "socat",
    ])?;

    let ready_check = Command::new("pg_isready")
        .args(["-h", "127.0.0.1", "-p", "54339"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if ready_check.success() {
        return Err(RunnerError::usage(format!(
            "Port 54339 is already accepting PostgreSQL connections; refusing to reuse it.\nEvidence directory: {}",
            log_root.display()
        )));
    }

    let lab = unique_temp_dir(&tmp_root, "scarlett-native-checks-pg")?;
    let pgdata = lab.join("pgdata");
    let pgsock = lab.join("pgsock");
    fs::create_dir_all(&pgsock)?;

    let extension_path = prepare_pgvector_extension(&lab, &log_root)?;

    let mut initdb = Command::new("initdb");
    initdb.args([
        "-D",
        &pgdata.to_string_lossy(),
        "--auth=trust",
        "--username=factory",
        "--no-locale",
        "--encoding=UTF8",
    ]);
    if run_status_logged(&mut initdb, &log_root.join("initdb.log"))? != 0 {
        eprintln!("{}", tail_file(&log_root.join("initdb.log"), 60));
        return Err(RunnerError::usage(
            "Could not initialize disposable PostgreSQL.",
        ));
    }

    let mut pg_opts = format!(
        "-h 127.0.0.1 -p 54339 -k {} -c listen_addresses=127.0.0.1",
        pgsock.display()
    );
    if let Some(ext) = &extension_path {
        pg_opts.push_str(&format!(
            " -c extension_control_path={}:\\$system",
            ext.display()
        ));
    }

    let mut pg_start = Command::new("pg_ctl");
    pg_start.args([
        "-D",
        &pgdata.to_string_lossy(),
        "-w",
        "-t",
        "30",
        "-o",
        &pg_opts,
        "-l",
        &log_root.join("postgres.log").to_string_lossy(),
        "start",
    ]);
    if run_status_logged(&mut pg_start, &log_root.join("pg-start.log"))? != 0 {
        eprintln!("{}", tail_file(&log_root.join("pg-start.log"), 40));
        eprintln!("{}", tail_file(&log_root.join("postgres.log"), 60));
        return Err(RunnerError::usage(
            "Could not start disposable PostgreSQL on port 54339.",
        ));
    }

    let outcome = run_inner_with_pg(
        &repo,
        &tmp_root,
        &log_root,
        &cfg,
        &pgsock,
        extension_path.as_deref(),
    );

    let mut pg_stop = Command::new("pg_ctl");
    pg_stop.args(["-D", &pgdata.to_string_lossy(), "-w", "stop", "-m", "fast"]);
    let _ = run_status_logged(&mut pg_stop, &log_root.join("postgres-stop.log"));
    let _ = fs::remove_dir_all(&lab);
    outcome
}

fn run_inner_with_pg(
    repo: &Path,
    tmp_root: &Path,
    log_root: &Path,
    cfg: &NativeChecksConfig,
    pgsock: &Path,
    extension_path: Option<&Path>,
) -> Result<()> {
    if extension_path.is_some() {
        let mut ext_smoke = Command::new("psql");
        ext_smoke.args([
            "--host=127.0.0.1",
            "--port=54339",
            "--username=factory",
            "--set",
            "ON_ERROR_STOP=1",
            "--dbname=postgres",
            "--command=CREATE EXTENSION vector",
            "--command=CREATE EXTENSION pgcrypto",
        ]);
        if run_status_logged(&mut ext_smoke, &log_root.join("extension-smoke.log"))? != 0 {
            eprintln!("{}", tail_file(&log_root.join("extension-smoke.log"), 40));
            return Err(RunnerError::usage(
                "Could not create pgvector and system pgcrypto in the disposable cluster.",
            ));
        }
    }

    let provider_socket = PathBuf::from(require_env("SCARLETT_NATIVE_CHECKS_PROVIDER_SOCKET")?);
    if !is_socket(&provider_socket) {
        return Err(RunnerError::usage(format!(
            "Loopback provider socket is unavailable: {}",
            provider_socket.display()
        )));
    }
    let sandbox_bridge_log = log_root.join("rig-provider-sandbox-bridge.log");
    let mut socat_cmd = Command::new("socat");
    socat_cmd.args([
        "-d",
        "-d",
        "TCP-LISTEN:11001,bind=127.0.0.1,reuseaddr,fork",
        &format!("UNIX-CONNECT:{}", provider_socket.display()),
    ]);
    let mut sandbox_bridge = ServerGuard::spawn(socat_cmd, &sandbox_bridge_log)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut bound = false;
    while Instant::now() < deadline {
        if sandbox_bridge.try_exited()? {
            eprintln!("{}", tail_file(&sandbox_bridge_log, 40));
            return Err(RunnerError::usage(
                "Could not start the isolated loopback provider bridge.",
            ));
        }
        if fs::read_to_string(&sandbox_bridge_log)
            .map(|s| s.contains("listening on AF=2 127.0.0.1:11001"))
            .unwrap_or(false)
        {
            bound = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    if !bound {
        return Err(RunnerError::usage(
            "Isolated provider bridge did not bind loopback port 11001.",
        ));
    }

    let no_node_bin = tmp_root.join("scarlett-native-checks-no-node");
    fs::create_dir_all(&no_node_bin)?;
    let false_bin = find_in_path("false")
        .ok_or_else(|| RunnerError::usage("false executable is unavailable."))?;
    for tool in ["node", "nodejs", "npm", "npx"] {
        let link = no_node_bin.join(tool);
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&false_bin, &link)?;
    }
    let effective_path = format!(
        "{}:{}",
        no_node_bin.display(),
        env::var("PATH").unwrap_or_default()
    );

    let pg_db_log = log_root.join("postgres-databases.log");
    reset_databases(&pg_db_log)?;
    let _ = std::os::unix::fs::symlink(".s.PGSQL.54339", pgsock.join(".s.PGSQL.5432"));

    let database_url = "postgres://factory@127.0.0.1:54339/scarlett_rust_parity";
    let reconcile_url = "postgres://factory@127.0.0.1:54339/scarlett_reconcile";
    let pg_test_url = "postgres://factory:factory@127.0.0.1:54339/scarlett_pg_test";
    let pg_wf_url = "postgres://factory:factory@127.0.0.1:54339/scarlett_pg_workflow_test";
    let readiness_url =
        "postgres://factory:factory@127.0.0.1:54339/scarlett_custom_provider_readiness";
    let cred_url = "postgres://factory:factory@127.0.0.1:54339/scarlett_credential_reads";
    let session_policy_url = "postgres://factory:factory@127.0.0.1:54339/scarlett_session_policy";

    let manifests = discover_manifests(&repo)?;
    let total = manifests.len();
    if total == 0 {
        return Err(RunnerError::usage("No Rust Cargo manifests were found."));
    }

    let cargo_target_dir = env_non_empty("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| tmp_root.join("scarlett-native-checks-target"));
    let toolchain_summary = fs::read_to_string(log_root.join("toolchain.log"))
        .unwrap_or_default()
        .replace('\n', " ");

    println!("Toolchain: {toolchain_summary}");
    println!("Manifest count: {total}");
    println!("PostgreSQL: {database_url}");
    println!("ORT shared library: {}", cfg.embed_ort_dylib.display());
    if extension_path.is_some() {
        if let Some(dir) = env_non_empty("SCARLETT_PGVECTOR_EXTENSION_DIR") {
            println!("pgvector extension files: {dir}");
        }
        if let Some(lib) = env_non_empty("SCARLETT_PGVECTOR_LIBRARY") {
            println!("pgvector shared library: {lib}");
        }
    }
    println!("Cargo target directory: {}", cargo_target_dir.display());
    println!("Per-manifest logs: {}", log_root.display());
    let results_tsv = log_root.join("results.tsv");
    println!("Results: {}", results_tsv.display());
    fs::write(
        &results_tsv,
        "manifest\tstatus\texit\tsuites\tpassed\tfailed\tignored\tmeasured\tfiltered\tlog\n",
    )?;

    let mut passed_manifests = 0usize;
    let mut failed_manifests = 0usize;
    let mut total_suites = 0usize;
    let mut total_passed = 0usize;
    let mut total_failed = 0usize;
    let mut total_ignored = 0usize;
    let mut total_measured = 0usize;
    let mut total_filtered = 0usize;

    for manifest in &manifests {
        let relative = manifest
            .strip_prefix(repo)
            .unwrap_or(manifest)
            .to_string_lossy()
            .to_string();
        let trimmed = relative
            .strip_prefix("rust/")
            .unwrap_or(&relative)
            .strip_suffix("/Cargo.toml")
            .unwrap_or(&relative);
        let is_root_workspace = manifest == &repo.join("Cargo.toml");
        let log_path = if is_root_workspace {
            log_root.join("root-workspace.log")
        } else {
            log_root.join(format!("{}.log", trimmed.replace('/', "_")))
        };

        reset_databases(&pg_db_log)?;
        println!("RUN {relative}");

        let mut cmd = Command::new(&cfg.cargo);
        cmd.env("PATH", &effective_path)
            .env("RUSTC", &cfg.rustc)
            .env("RUSTDOC", &cfg.rustdoc)
            .env("RUSTC_WRAPPER", "")
            .env("RUSTC_WORKSPACE_WRAPPER", "")
            .env("CARGO_NET_OFFLINE", "true")
            .env("CARGO_TARGET_DIR", &cargo_target_dir)
            .env("PGHOST", "127.0.0.1")
            .env("PGPORT", "54339")
            .env("PGUSER", "factory")
            .env("PGPASSWORD", "factory")
            .env("TZ", "UTC")
            .env("PGOPTIONS", "-c timezone=UTC")
            .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
            .env("SCARLETT_PARITY_PG_PORT", "54339")
            .env("SCARLETT_PARITY_RECONCILE_DB", "yes")
            .env("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB", "yes")
            .env("SCARLETT_PG_TEST_DISPOSABLE", "yes")
            .env("SCARLETT_PG_TEST_PORT", "54339")
            .env("SCARLETT_PG_TEST_SOCKET_DIR", pgsock)
            .env("SCARLETT_PG_TEST_USER", "factory")
            .env("SCARLETT_PG_TEST_PASSWORD", "factory")
            .env("SCARLETT_RIG_BASE_URL", "http://127.0.0.1:11001/v1")
            .env("SCARLETT_RIG_API_KEY", "scarlett-native-checks")
            .env("DATABASE_URL", database_url)
            .env("RECONCILE_DATABASE_URL", reconcile_url)
            .env("SCARLETT_PARITY_DB", "scarlett_rust_parity")
            .env("SCARLETT_PG_TEST_URL", pg_test_url)
            .env("SCARLETT_PG_WORKFLOW_TEST_URL", pg_wf_url)
            .env("SCARLETT_CUSTOM_PROVIDER_READINESS_DB", readiness_url)
            .env("SCARLETT_CREDENTIAL_READ_DB", cred_url)
            .env("SCARLETT_SESSION_POLICY_DISPOSABLE_DB", "yes")
            .env("SCARLETT_SESSION_POLICY_TEST_URL", session_policy_url)
            .env("PG_URL", pg_wf_url)
            .env(
                "SCARLETT_GATEWAY_CATALOG_ORACLE",
                repo.join("rust/parity/factory-gateway-catalog-receipts.json"),
            )
            .env(
                "SCARLETT_REASONING_RECEIPTS",
                repo.join("rust/parity/factory-model-reasoning-all.json"),
            )
            .env("SCARLETT_EMBED_ORT_DYLIB", &cfg.embed_ort_dylib)
            .env("SCARLETT_EMBED_MODEL_DIR", &cfg.embed_model_dir)
            .env("SCARLETT_UI_DIST", &cfg.ui_dist);

        let is_static_ui = relative == "rust/static-ui-smoke/Cargo.toml";
        if is_root_workspace {
            cmd.args([
                "test",
                "--locked",
                "--no-fail-fast",
                "--workspace",
                "--manifest-path",
                &manifest.to_string_lossy(),
                "--",
                "--include-ignored",
                "--test-threads=1",
            ]);
        } else if is_static_ui {
            cmd.args([
                "run",
                "--locked",
                "--manifest-path",
                &manifest.to_string_lossy(),
                "--",
                &cfg.ui_dist.to_string_lossy(),
            ]);
        } else {
            cmd.args([
                "test",
                "--locked",
                "--no-fail-fast",
                "--manifest-path",
                &manifest.to_string_lossy(),
                "--",
                "--include-ignored",
                "--test-threads=1",
            ]);
        }

        let rc = run_status_logged(&mut cmd, &log_path)?;
        let counts = if is_static_ui {
            let verified = rc == 0
                && fs::read_to_string(&log_path)
                    .map(|s| {
                        s.lines().any(|l| {
                            l == "Verified zero body bytes on the wire for all six HEAD requests."
                        })
                    })
                    .unwrap_or(false);
            TestCounts {
                suites: 1,
                passed: usize::from(verified),
                failed: usize::from(!verified),
                ignored: 0,
                measured: 0,
                filtered: 0,
            }
        } else {
            let log_text = fs::read_to_string(&log_path).unwrap_or_default();
            parse_test_result_counts(&log_text)
        };

        total_suites += counts.suites;
        total_passed += counts.passed;
        total_failed += counts.failed;
        total_ignored += counts.ignored;
        total_measured += counts.measured;
        total_filtered += counts.filtered;

        let ok = rc == 0
            && counts.suites > 0
            && counts.failed == 0
            && counts.ignored == 0
            && counts.filtered == 0;
        let status = if ok {
            passed_manifests += 1;
            "PASS"
        } else {
            failed_manifests += 1;
            eprintln!("{}", tail_file(&log_path, 80));
            "FAIL"
        };

        append_line(
            &results_tsv,
            &format!(
                "{relative}\t{status}\t{rc}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                counts.suites,
                counts.passed,
                counts.failed,
                counts.ignored,
                counts.measured,
                counts.filtered,
                log_path.display()
            ),
        )?;
        println!(
            "{status} {relative}: exit={rc} suites={} passed={} failed={} ignored={} measured={} filtered={}",
            counts.suites,
            counts.passed,
            counts.failed,
            counts.ignored,
            counts.measured,
            counts.filtered
        );
    }

    sandbox_bridge.stop();
    println!(
        "RESULT manifests={total} passed={passed_manifests} failed={failed_manifests} suites={total_suites} tests_passed={total_passed} tests_failed={total_failed} ignored={total_ignored} measured={total_measured} filtered={total_filtered} logs={}",
        log_root.display()
    );
    if failed_manifests == 0 && total_ignored == 0 && total_filtered == 0 {
        Ok(())
    } else {
        Err(RunnerError::fail(
            "One or more native check manifests failed.",
        ))
    }
}

struct NativeChecksConfig {
    cargo: PathBuf,
    rustc: PathBuf,
    rustdoc: PathBuf,
    cargo_home: PathBuf,
    embed_model_dir: PathBuf,
    embed_ort_dylib: PathBuf,
    ui_dist: PathBuf,
}

fn resolve_disk_backed_tmp() -> Result<PathBuf> {
    let raw = env_non_empty("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            home_dir()
                .unwrap_or_else(|_| PathBuf::from("/root"))
                .join(".cache/tmp")
        });
    fs::create_dir_all(&raw)?;
    let resolved = canonical_existing(&raw)?;
    if resolved == Path::new("/tmp") || resolved.starts_with("/tmp/") {
        return Err(RunnerError::usage(format!(
            "TMPDIR must be disk-backed, not /tmp: {}",
            resolved.display()
        )));
    }
    Ok(resolved)
}

fn validate_config(log_root: &Path) -> Result<NativeChecksConfig> {
    let cargo = PathBuf::from(require_env("SCARLETT_CARGO")?);
    let rustc = PathBuf::from(require_env("SCARLETT_RUSTC")?);
    let embed_model_dir = PathBuf::from(require_env("SCARLETT_EMBED_MODEL_DIR")?);
    let embed_ort_dylib = PathBuf::from(require_env("SCARLETT_EMBED_ORT_DYLIB")?);
    let ui_dist_raw = PathBuf::from(require_env("SCARLETT_UI_DIST")?);

    if !embed_model_dir.is_dir() {
        return Err(RunnerError::usage(format!(
            "SCARLETT_EMBED_MODEL_DIR is not a directory: {}",
            embed_model_dir.display()
        )));
    }
    if !is_executable(&cargo) {
        return Err(RunnerError::usage(format!(
            "Not executable: {}",
            cargo.display()
        )));
    }
    if !is_executable(&rustc) {
        return Err(RunnerError::usage(format!(
            "Not executable: {}",
            rustc.display()
        )));
    }
    if !embed_ort_dylib.is_file() {
        return Err(RunnerError::usage(format!(
            "SCARLETT_EMBED_ORT_DYLIB is not a file: {}",
            embed_ort_dylib.display()
        )));
    }
    if !ui_dist_raw.is_absolute() || !ui_dist_raw.is_dir() {
        return Err(RunnerError::usage(format!(
            "SCARLETT_UI_DIST must be an existing absolute release bundle directory: {}",
            ui_dist_raw.display()
        )));
    }
    let ui_dist = canonical_existing(&ui_dist_raw)?;

    let rustdoc = env_non_empty("SCARLETT_RUSTDOC")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            rustc
                .parent()
                .map(|p| p.join("rustdoc"))
                .unwrap_or_else(|| PathBuf::from("rustdoc"))
        });
    if !is_executable(&rustdoc) {
        return Err(RunnerError::usage(format!(
            "Pinned rustdoc is not executable: {}",
            rustdoc.display()
        )));
    }

    let cargo_home_raw = env_non_empty("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            home_dir()
                .unwrap_or_else(|_| PathBuf::from("/root"))
                .join(".cargo")
        });
    if !cargo_home_raw.is_dir() {
        return Err(RunnerError::usage(format!(
            "CARGO_HOME is not a directory: {}",
            cargo_home_raw.display()
        )));
    }
    let cargo_home = canonical_existing(&cargo_home_raw)?;

    let tc_log = log_root.join("toolchain.log");
    let mut combined = String::new();
    for tool in [&cargo, &rustc, &rustdoc] {
        let out = Command::new(tool).arg("--version").output()?;
        if !out.status.success() {
            return Err(RunnerError::usage(format!(
                "Could not inspect toolchain binary: {}",
                tool.display()
            )));
        }
        combined.push_str(&String::from_utf8_lossy(&out.stdout));
    }
    fs::write(&tc_log, &combined)?;
    if !has_pinned_toolchain(&combined) {
        eprint!("{combined}");
        return Err(RunnerError::usage(format!(
            "SCARLETT_CARGO, SCARLETT_RUSTC, and SCARLETT_RUSTDOC must all be Rust 1.97.1.\nEvidence directory: {}",
            log_root.display()
        )));
    }

    Ok(NativeChecksConfig {
        cargo,
        rustc,
        rustdoc,
        cargo_home,
        embed_model_dir,
        embed_ort_dylib,
        ui_dist,
    })
}

fn line_matches_pinned_version(line: &str, prefix: &str) -> bool {
    line.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

fn has_pinned_toolchain(version_output: &str) -> bool {
    let mut has_cargo = false;
    let mut has_rustc = false;
    let mut has_rustdoc = false;
    for line in version_output.lines() {
        if line_matches_pinned_version(line, "cargo 1.97.1") {
            has_cargo = true;
        }
        if line_matches_pinned_version(line, "rustc 1.97.1") {
            has_rustc = true;
        }
        if line_matches_pinned_version(line, "rustdoc 1.97.1") {
            has_rustdoc = true;
        }
    }
    has_cargo && has_rustc && has_rustdoc
}

fn prepare_pgvector_extension(lab: &Path, log_root: &Path) -> Result<Option<PathBuf>> {
    let ext_dir = env_non_empty("SCARLETT_PGVECTOR_EXTENSION_DIR");
    let ext_lib = env_non_empty("SCARLETT_PGVECTOR_LIBRARY");
    if ext_dir.is_none() && ext_lib.is_none() {
        return Ok(None);
    }
    let (Some(dir), Some(lib)) = (ext_dir, ext_lib) else {
        return Err(RunnerError::usage(format!(
            "Set both SCARLETT_PGVECTOR_EXTENSION_DIR and SCARLETT_PGVECTOR_LIBRARY.\nEvidence directory: {}",
            log_root.display()
        )));
    };
    let dir_path = PathBuf::from(dir);
    let lib_path = PathBuf::from(&lib);
    if !dir_path.join("vector.control").is_file() || !lib_path.is_file() {
        return Err(RunnerError::usage(
            "The supplied pgvector control files or shared library are unavailable.",
        ));
    }
    let out_base = lab.join("extensions");
    let out_ext = out_base.join("extension");
    fs::create_dir_all(&out_ext)?;
    for entry in fs::read_dir(&dir_path)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == "vector.control"
            || (name_str.starts_with("vector--") && name_str.ends_with(".sql"))
        {
            fs::copy(entry.path(), out_ext.join(&name))?;
        }
    }
    let control_path = out_ext.join("vector.control");
    let control_text = fs::read_to_string(&control_path)?;
    let mut rewritten = String::new();
    for line in control_text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("module_pathname") && trimmed.contains('=') {
            continue;
        }
        rewritten.push_str(line);
        rewritten.push('\n');
    }
    rewritten.push_str(&format!("module_pathname = '{lib}'\n"));
    fs::write(&control_path, rewritten)?;
    Ok(Some(out_base))
}

fn reset_databases(log_path: &Path) -> Result<()> {
    let log_file = File::options().create(true).append(true).open(log_path)?;
    for db in DATABASES {
        let drop_status = Command::new("dropdb")
            .env("PGHOST", "127.0.0.1")
            .env("PGPORT", "54339")
            .env("PGUSER", "factory")
            .env("PGPASSWORD", "factory")
            .args(["--maintenance-db=postgres", "--if-exists", "--force", db])
            .stdout(Stdio::from(log_file.try_clone()?))
            .stderr(Stdio::from(log_file.try_clone()?))
            .status()?;
        if !drop_status.success() {
            return Err(RunnerError::fail(format!("dropdb failed for {db}")));
        }
        let create_status = Command::new("createdb")
            .env("PGHOST", "127.0.0.1")
            .env("PGPORT", "54339")
            .env("PGUSER", "factory")
            .env("PGPASSWORD", "factory")
            .args(["--maintenance-db=postgres", db])
            .stdout(Stdio::from(log_file.try_clone()?))
            .stderr(Stdio::from(log_file.try_clone()?))
            .status()?;
        if !create_status.success() {
            return Err(RunnerError::fail(format!("createdb failed for {db}")));
        }
    }
    Ok(())
}

pub fn discover_manifests(repo: &Path) -> Result<Vec<PathBuf>> {
    let mut found = vec![repo.join("Cargo.toml")];
    walk_manifests(&repo.join("rust"), &mut found)?;
    found.sort();
    Ok(found)
}

fn walk_manifests(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            let is_separate_proof_toolchain =
                dir.file_name().is_some_and(|parent| parent == "verify")
                    && dir
                        .parent()
                        .and_then(Path::file_name)
                        .is_some_and(|parent| parent == "verified-factory")
                    && matches!(name.to_str(), Some("flux-check" | "verus-check"));
            if name == "vendor" || name == "target" || is_separate_proof_toolchain {
                continue;
            }
            walk_manifests(&path, out)?;
        } else if meta.is_file() && name == "Cargo.toml" {
            out.push(path);
        }
    }
    Ok(())
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct TestCounts {
    pub suites: usize,
    pub passed: usize,
    pub failed: usize,
    pub ignored: usize,
    pub measured: usize,
    pub filtered: usize,
}

pub fn parse_test_result_counts(log: &str) -> TestCounts {
    let mut counts = TestCounts::default();
    for line in log.lines() {
        if !line.starts_with("test result:") {
            continue;
        }
        counts.suites += 1;
        let tokens: Vec<&str> = line.split_whitespace().collect();
        for i in 1..tokens.len() {
            let prev = tokens[i - 1].parse::<usize>().unwrap_or(0);
            match tokens[i] {
                "passed;" => counts.passed += prev,
                "failed;" => counts.failed += prev,
                "ignored;" => counts.ignored += prev,
                "measured;" => counts.measured += prev,
                "filtered" if tokens.get(i + 1) == Some(&"out;") => counts.filtered += prev,
                _ => {}
            }
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cargo_test_summary_lines() {
        let sample = "running 3 tests\n\
                      test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\
                      test result: FAILED. 2 passed; 1 failed; 1 ignored; 0 measured; 2 filtered out; finished in 0.02s\n";
        let counts = parse_test_result_counts(sample);
        assert_eq!(
            counts,
            TestCounts {
                suites: 2,
                passed: 5,
                failed: 1,
                ignored: 1,
                measured: 0,
                filtered: 2,
            }
        );
    }

    #[test]
    fn validates_exact_pinned_toolchain_version() {
        let good = "cargo 1.97.1 (abc 2026-05-01)\nrustc 1.97.1 (def 2026-05-01)\nrustdoc 1.97.1\n";
        assert!(has_pinned_toolchain(good));
        let bad = "cargo 1.97.10 (abc)\nrustc 1.97.1 (def)\nrustdoc 1.97.1\n";
        assert!(!has_pinned_toolchain(bad));
    }
}
