use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::case_runner::{self, CaseContext};
use crate::manifest::{CaseSpec, DbMode, load_manifest};
use crate::test_binary::extract_dev_test_binary;
use crate::util::{
    Result, RunnerError, ServerGuard, append_line, canonical_existing, copy_dir_recursive,
    env_non_empty, home_dir, is_executable, reexec_via_scratch_launcher, repo_root, require_env,
    require_tools, resolve_executable_arg, run_status_logged, set_mode, tail_file, unique_temp_dir,
    wait_for_health,
};

const FIXTURE_BINS: [(&str, &str); 5] = [
    ("provider-check-fixture.rs", "provider-check-fixture"),
    ("gitlab-projects-fixture.rs", "gitlab-projects-fixture"),
    ("gitlab-status-fixture.rs", "gitlab-status-fixture"),
    ("gitlab-issue-read-fixture.rs", "gitlab-issue-read-fixture"),
    (
        "gitlab-merge-request-read-fixture.rs",
        "gitlab-merge-request-read-fixture",
    ),
];

pub fn run_outer(args: &[String]) -> Result<()> {
    if args.len() != 4 {
        return Err(RunnerError::usage(
            "Usage: parity-runner all-replays LAB NATIVE_RUST_ANYTHING CANDIDATE DIOXUS_PUBLIC_DIR",
        ));
    }
    let mut forward = vec!["all-replays".to_string()];
    forward.extend(args.iter().cloned());
    reexec_via_scratch_launcher(&forward)?;

    let repo = repo_root()?;
    let lab_source = canonical_existing(Path::new(&args[0]))?;
    let recorder = resolve_executable_arg(&args[1], "Rust Anything CLI")?;
    let candidate = canonical_existing(Path::new(&args[2]))?;
    let public_dir = canonical_existing(Path::new(&args[3]))?;

    if !lab_source.is_dir() {
        return Err(RunnerError::usage(format!(
            "Invalid shipped lab: {}",
            lab_source.display()
        )));
    }
    if !is_executable(&candidate) {
        return Err(RunnerError::usage(format!(
            "Candidate is not executable: {}",
            candidate.display()
        )));
    }
    if !public_dir.join("index.html").is_file() {
        return Err(RunnerError::usage(format!(
            "Dioxus public index.html is missing: {}",
            public_dir.display()
        )));
    }

    require_tools(&[
        "bwrap", "initdb", "pg_ctl", "createdb", "dropdb", "psql", "git", "rustc",
    ])?;

    let home = home_dir()?;
    let recorder_bin = recorder
        .parent()
        .ok_or_else(|| RunnerError::usage("Invalid recorder path"))?;

    let rustup = env_non_empty("RUSTUP")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cargo/bin/rustup"));
    let cargo_which = Command::new(&rustup)
        .args(["which", "--toolchain", "1.97.1", "cargo"])
        .output()?;
    if !cargo_which.status.success() {
        return Err(RunnerError::usage(
            "Cannot resolve the pinned 1.97.1 cargo through rustup.",
        ));
    }
    let cargo_path = PathBuf::from(String::from_utf8_lossy(&cargo_which.stdout).trim());
    let cargo_bin = cargo_path
        .parent()
        .ok_or_else(|| RunnerError::usage("Invalid cargo path"))?;

    let cargo_home = PathBuf::from(require_env("CARGO_HOME")?);
    let rustup_home = env_non_empty("RUSTUP_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".rustup"));

    let host_tmp = home.join(".cache/tmp");
    fs::create_dir_all(&host_tmp)?;

    let pg_port = env_non_empty("SCARLETT_PARITY_PG_PORT").unwrap_or_else(|| "54339".to_string());
    let http_port =
        env_non_empty("SCARLETT_PARITY_HTTP_PORT").unwrap_or_else(|| "44313".to_string());
    let warmup_port =
        env_non_empty("SCARLETT_PARITY_WARMUP_PORT").unwrap_or_else(|| "44314".to_string());
    let db_name = "scarlett_rust_parity";

    let artifact_dir = PathBuf::from(require_env("TARGET_REAPER_ARTIFACT_DIR")?);
    fs::create_dir_all(&artifact_dir)?;
    let summary = artifact_dir.join("summary.tsv");
    fs::write(&summary, "")?;

    let replay_only = env_non_empty("SCARLETT_REPLAY_ONLY").unwrap_or_default();
    let run_root = unique_temp_dir(&host_tmp, "sr")?;
    set_mode(&run_root, 0o700)?;
    let run_name = run_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("run");
    let replay_logs_dir = host_tmp.join("replay-logs").join(run_name);
    fs::create_dir_all(&replay_logs_dir)?;
    for sub in [
        "home/.cache/tmp",
        "tmp/mc",
        "pgsock",
        "logs",
        "output",
        "lab",
    ] {
        fs::create_dir_all(run_root.join(sub))?;
    }

    let parity_dir = repo.join("rust/parity");
    for (src, out_name) in FIXTURE_BINS {
        let status = Command::new("rustc")
            .args([
                "--edition=2024",
                &parity_dir.join(src).to_string_lossy(),
                "-o",
                &run_root.join("output").join(out_name).to_string_lossy(),
            ])
            .status()?;
        if !status.success() {
            return Err(RunnerError::fail(format!("Failed to compile {src}")));
        }
    }

    let harness_manifest = repo.join("rust/parity-harness-rs/Cargo.toml");
    let target_dir = run_root.join("target");
    let mut feed_checks_bin = String::new();
    if replay_only.is_empty() || filter_matches(&replay_only, "factory-work-item-patch") {
        let status = Command::new(&cargo_path)
            .env("CARGO_INCREMENTAL", "0")
            .args([
                "build",
                "-q",
                "--locked",
                "--target-dir",
                &target_dir.to_string_lossy(),
                "--manifest-path",
                &harness_manifest.to_string_lossy(),
                "--bin",
                "factory-feed-checks",
            ])
            .status()?;
        if !status.success() {
            return Err(RunnerError::fail("Failed to build factory-feed-checks"));
        }
        feed_checks_bin = target_dir
            .join("debug/factory-feed-checks")
            .to_string_lossy()
            .to_string();
    }

    let status = Command::new(&cargo_path)
        .env("CARGO_INCREMENTAL", "0")
        .args([
            "build",
            "-q",
            "--locked",
            "--target-dir",
            &target_dir.to_string_lossy(),
            "--manifest-path",
            &harness_manifest.to_string_lossy(),
            "--bin",
            "generate-factory-request-gate-routes",
            "--bin",
            "agent-stream",
        ])
        .status()?;
    if !status.success() {
        return Err(RunnerError::fail(
            "Failed to build parity-harness-rs route generator and agent-stream",
        ));
    }
    let route_generator = target_dir.join("debug/generate-factory-request-gate-routes");
    let agent_stream_oracle = target_dir.join("debug/agent-stream");

    let units_output = Command::new(&cargo_path)
        .args([
            "test",
            "--locked",
            "--no-run",
            "--manifest-path",
            &repo
                .join("crates/scarlett-server/Cargo.toml")
                .to_string_lossy(),
            "--bin",
            "dev",
            "--message-format=json",
        ])
        .output()?;
    if !units_output.status.success() {
        return Err(RunnerError::usage(
            "Could not build the scarlett-server unit-test binary.",
        ));
    }
    let units_test = extract_dev_test_binary(&String::from_utf8_lossy(&units_output.stdout))?;
    if !is_executable(&units_test) {
        return Err(RunnerError::usage(
            "Built scarlett-server unit-test binary is not executable.",
        ));
    }

    let lab = run_root.join("lab/original");
    copy_dir_recursive(&lab_source, &lab, &[])?;
    for scratch in [".scarlett", ".cache", "tmp", "logs", "pgdata", "pgsock"] {
        let p = lab.join(scratch);
        let _ = fs::remove_dir_all(&p);
        let _ = fs::remove_file(&p);
        fs::create_dir_all(&p)?;
    }
    let _ = fs::remove_file(lab.join("pg.log"));
    let exe = env::current_exe()?;
    let bwrap_path = format!(
        "{}:{}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
        cargo_bin.display(),
        recorder_bin.display()
    );
    let db_url = format!("postgres://factory:factory@127.0.0.1:{pg_port}/{db_name}");

    let mut bwrap = Command::new("bwrap");
    bwrap.args([
        "--unshare-net",
        "--unshare-pid",
        "--die-with-parent",
        "--clearenv",
        "--ro-bind",
        "/",
        "/",
        "--bind",
        &run_root.to_string_lossy(),
        &run_root.to_string_lossy(),
        "--bind",
        &replay_logs_dir.to_string_lossy(),
        &replay_logs_dir.to_string_lossy(),
        "--bind",
        &summary.to_string_lossy(),
        &summary.to_string_lossy(),
        "--bind",
        &run_root.join("tmp").to_string_lossy(),
        "/tmp",
        "--ro-bind",
        &repo.to_string_lossy(),
        &repo.to_string_lossy(),
    ]);
    if let Ok(rel_tmp) = lab_source.strip_prefix("/tmp") {
        let mount_dir = run_root.join("tmp").join(rel_tmp);
        fs::create_dir_all(&mount_dir)?;
        bwrap.args([
            "--ro-bind",
            &lab_source.to_string_lossy(),
            &lab_source.to_string_lossy(),
        ]);
    }
    bwrap.args([
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--chdir",
        &lab.to_string_lossy(),
        "--overlay-src",
        &cargo_home.to_string_lossy(),
        "--tmp-overlay",
        &cargo_home.to_string_lossy(),
        "--setenv",
        "CARGO_HOME",
        &cargo_home.to_string_lossy(),
        "--setenv",
        "RUSTUP_HOME",
        &rustup_home.to_string_lossy(),
        "--setenv",
        "CARGO_NET_OFFLINE",
        "true",
        "--setenv",
        "RUSTC_WRAPPER",
        "",
        "--setenv",
        "CARGO_TARGET_DIR",
        &run_root.join("cargo-target").to_string_lossy(),
        "--setenv",
        "PATH",
        &bwrap_path,
        "--setenv",
        "HOME",
        &run_root.join("home").to_string_lossy(),
        "--setenv",
        "TMPDIR",
        &run_root.join("tmp").to_string_lossy(),
        "--setenv",
        "REPLAY_SUMMARY",
        &summary.to_string_lossy(),
        "--setenv",
        "TARGET_REAPER_RUN_ROOT",
        &run_root.to_string_lossy(),
        "--setenv",
        "TARGET_REAPER_ARTIFACT_DIR",
        &replay_logs_dir.to_string_lossy(),
        "--setenv",
        "FACTORY_FEED_CHECKS",
        &feed_checks_bin,
        "--setenv",
        "REPO",
        &repo.to_string_lossy(),
        "--setenv",
        "SCARLETT_PARITY_REPO",
        &repo.to_string_lossy(),
        "--setenv",
        "PARITY_DIR",
        &parity_dir.to_string_lossy(),
        "--setenv",
        "LAB",
        &lab.to_string_lossy(),
        "--setenv",
        "RECORDER",
        &recorder.to_string_lossy(),
        "--setenv",
        "CANDIDATE",
        &candidate.to_string_lossy(),
        "--setenv",
        "REPLAY_ONLY",
        &replay_only,
        "--setenv",
        "REPLAY_LOGS",
        &replay_logs_dir.to_string_lossy(),
        "--setenv",
        "FAKE_PROVIDER_SERVER",
        &env_non_empty("FAKE_PROVIDER_SERVER").unwrap_or_default(),
        "--setenv",
        "AGENT_STREAM_ORACLE",
        &agent_stream_oracle.to_string_lossy(),
        "--setenv",
        "DIOXUS_PUBLIC_DIR",
        &public_dir.to_string_lossy(),
        "--setenv",
        "RUN_ROOT",
        &run_root.to_string_lossy(),
        "--setenv",
        "ROUTE_GENERATOR",
        &route_generator.to_string_lossy(),
        "--setenv",
        "UNITS_TEST",
        &units_test.to_string_lossy(),
        "--setenv",
        "PGHOST",
        "127.0.0.1",
        "--setenv",
        "PG_PORT",
        &pg_port,
        "--setenv",
        "PGPORT",
        &pg_port,
        "--setenv",
        "SCARLETT_PARITY_HTTP_PORT",
        &http_port,
        "--setenv",
        "SCARLETT_PARITY_PG_PORT",
        &pg_port,
        "--setenv",
        "SCARLETT_PARITY_WARMUP_PORT",
        &warmup_port,
        "--setenv",
        "PGUSER",
        "factory",
        "--setenv",
        "PGPASSWORD",
        "factory",
        "--setenv",
        "SCARLETT_PARITY_DB",
        db_name,
        "--setenv",
        "DATABASE_URL",
        &db_url,
        "--setenv",
        "SCARLETT_PARITY_DISPOSABLE_DB",
        "yes",
        "--setenv",
        "SCARLETT_PARITY_NATIVE_ONLY",
        "yes",
        "--setenv",
        "FACTORY_CREDENTIAL_ENCRYPTION_KEY",
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        "--setenv",
        "FACTORY_STATE_SECRET",
        "scarlett-isolated-replay",
        "--setenv",
        "SCARLETT_TELEMETRY_DISABLED",
        "1",
        "--setenv",
        "SCARLETT_OFFLINE",
        "true",
        "--setenv",
        "SCARLETT_AUTO_REFRESH_PROVIDERS",
        "false",
    ]);
    if let Ok(tc) = env::var("RUSTUP_TOOLCHAIN")
        && !tc.is_empty()
    {
        bwrap.args(["--setenv", "RUSTUP_TOOLCHAIN", &tc]);
    }
    bwrap.arg("--").arg(&exe).arg("all-replays-inner");

    let status = bwrap.status()?;
    if env_non_empty("SCARLETT_REPLAY_KEEP_TMP").as_deref() == Some("yes") {
        eprintln!("Replay workspace retained: {}", run_root.display());
    } else {
        let _ = fs::remove_dir_all(&run_root);
    }

    if status.success() {
        Ok(())
    } else {
        Err(RunnerError::with_code(
            status.code().unwrap_or(1) as u8,
            "One or more parity replays failed.",
        ))
    }
}

pub fn run_inner() -> Result<()> {
    let run_root = PathBuf::from(require_env("RUN_ROOT")?);
    let repo = PathBuf::from(require_env("REPO")?);
    let parity_dir = PathBuf::from(require_env("PARITY_DIR")?);
    let lab = PathBuf::from(require_env("LAB")?);
    let recorder = PathBuf::from(require_env("RECORDER")?);
    let candidate = PathBuf::from(require_env("CANDIDATE")?);
    let public_dir = PathBuf::from(require_env("DIOXUS_PUBLIC_DIR")?);
    let route_generator = PathBuf::from(require_env("ROUTE_GENERATOR")?);
    let summary = PathBuf::from(require_env("REPLAY_SUMMARY")?);
    let replay_logs = PathBuf::from(require_env("REPLAY_LOGS")?);
    let replay_only = env_non_empty("REPLAY_ONLY").unwrap_or_default();
    let pg_port = env_non_empty("SCARLETT_PARITY_PG_PORT").unwrap_or_else(|| "54339".to_string());
    let warmup_port: u16 = env_non_empty("SCARLETT_PARITY_WARMUP_PORT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(44314);
    let db_name =
        env_non_empty("SCARLETT_PARITY_DB").unwrap_or_else(|| "scarlett_rust_parity".to_string());
    let pgdata = run_root.join("pgdata");
    let template_db = "scarlett_rust_parity_template";

    fs::write(&summary, "")?;
    prepare_template_db(
        &pgdata,
        &run_root,
        &parity_dir,
        &candidate,
        &pg_port,
        warmup_port,
        template_db,
    )?;

    let outcome = run_inner_cases(
        &repo,
        &parity_dir,
        &lab,
        &recorder,
        &candidate,
        &public_dir,
        &route_generator,
        &run_root,
        &pgdata,
        &pg_port,
        &db_name,
        template_db,
        &replay_only,
        &summary,
        &replay_logs,
    );

    let _ = Command::new("dropdb")
        .args([
            "-h",
            "127.0.0.1",
            "-p",
            &pg_port,
            "-U",
            "factory",
            "--if-exists",
            "--force",
            &db_name,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = Command::new("pg_ctl")
        .args(["-D", &pgdata.to_string_lossy(), "-w", "stop", "-m", "fast"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    outcome
}

#[allow(clippy::too_many_arguments)]
fn run_inner_cases(
    repo: &Path,
    parity_dir: &Path,
    lab: &Path,
    recorder: &Path,
    candidate: &Path,
    public_dir: &Path,
    route_generator: &Path,
    run_root: &Path,
    pgdata: &Path,
    pg_port: &str,
    db_name: &str,
    template_db: &str,
    replay_only: &str,
    summary: &Path,
    replay_logs: &Path,
) -> Result<()> {
    let manifest_path = parity_dir.join("parity-manifest.tsv");
    let manifest_specs: Vec<CaseSpec> = if manifest_path.is_file() {
        load_manifest(&manifest_path)?
    } else {
        Vec::new()
    };

    if manifest_specs.is_empty() {
        return Err(RunnerError::usage("No parity manifest cases were found."));
    }
    let selected_count = manifest_specs
        .iter()
        .filter(|spec| replay_only.is_empty() || filter_matches(replay_only, &spec.id))
        .count();
    if selected_count == 0 {
        return Err(RunnerError::usage(format!(
            "No parity manifest cases match SCARLETT_REPLAY_ONLY={replay_only}"
        )));
    }

    let ctx = CaseContext {
        repo: repo.to_path_buf(),
        parity_dir: parity_dir.to_path_buf(),
        lab: lab.to_path_buf(),
        recorder: Some(recorder.to_path_buf()),
        candidate: candidate.to_path_buf(),
        ui_dist: Some(public_dir.to_path_buf()),
        route_generator: Some(route_generator.to_path_buf()),
    };

    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut invocations = 0usize;

    for spec in &manifest_specs {
        if !replay_only.is_empty() && !filter_matches(replay_only, &spec.id) {
            continue;
        }
        invocations += 1;
        let setup_log = run_root.join("logs").join(format!("{}.setup.log", spec.id));
        let run_log = run_root.join("logs").join(format!("{}.log", spec.id));
        let mut setup_rc = 0i32;

        if spec.db_mode == DbMode::Template {
            if let Err(err) = reset_from_template(pg_port, template_db, db_name, &setup_log) {
                let _ = fs::write(&setup_log, err.to_string());
                setup_rc = 1;
            }
        } else if spec.db_mode == DbMode::Empty
            && let Err(err) = reset_empty_db(pg_port, db_name, &setup_log)
        {
            let _ = fs::write(&setup_log, err.to_string());
            setup_rc = 1;
        }

        let run_rc = if spec.db_mode == DbMode::Isolated {
            let _ = Command::new("pg_ctl")
                .args(["-D", &pgdata.to_string_lossy(), "-w", "stop", "-m", "fast"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let res = case_runner::execute_case(spec, &ctx);
            start_template_server(pgdata, run_root, pg_port)?;
            match res {
                Ok(()) => 0,
                Err(err) => {
                    let _ = fs::write(&run_log, err.to_string());
                    i32::from(err.code)
                }
            }
        } else {
            match case_runner::execute_case(spec, &ctx) {
                Ok(()) => 0,
                Err(err) => {
                    let _ = fs::write(&run_log, err.to_string());
                    i32::from(err.code)
                }
            }
        };

        let _ = fs::copy(
            &setup_log,
            replay_logs.join(format!("{}.setup.log", spec.id)),
        );
        let _ = fs::copy(&run_log, replay_logs.join(format!("{}.run.log", spec.id)));
        if setup_rc == 0 && run_rc == 0 {
            println!("PASS {}", spec.id);
            append_line(summary, &format!("{}\tPASS\t0", spec.id))?;
            passed += 1;
        } else {
            println!("FAIL {} (setup={setup_rc} run={run_rc})", spec.id);
            append_line(
                summary,
                &format!("{}\tFAIL\tsetup={setup_rc} run={run_rc}", spec.id),
            )?;
            if setup_rc != 0 {
                println!("{} setup output:\n{}", spec.id, tail_file(&setup_log, 40));
            }
            if run_rc != 0 {
                println!("{} replay output:\n{}", spec.id, tail_file(&run_log, 200));
            }
            failed += 1;
        }
    }

    println!(
        "\nSummary: {} manifest cases, {} invocations, {} passed, {} failed.",
        manifest_specs.len(),
        invocations,
        passed,
        failed
    );
    println!("Detailed summary: {}", summary.display());
    if failed == 0 {
        Ok(())
    } else {
        Err(RunnerError::fail("Parity replay failures occurred."))
    }
}

fn prepare_template_db(
    pgdata: &Path,
    run_root: &Path,
    parity_dir: &Path,
    candidate: &Path,
    pg_port: &str,
    warmup_port: u16,
    template_db: &str,
) -> Result<()> {
    let init_status = Command::new("initdb")
        .args([
            "-D",
            &pgdata.to_string_lossy(),
            "--auth=trust",
            "--username=factory",
            "--no-locale",
            "--encoding=UTF8",
        ])
        .stdout(Stdio::null())
        .status()?;
    if !init_status.success() {
        return Err(RunnerError::fail("initdb failed for template database."));
    }
    start_template_server(pgdata, run_root, pg_port)?;
    let create_status = Command::new("createdb")
        .args([
            "-h",
            "127.0.0.1",
            "-p",
            pg_port,
            "-U",
            "factory",
            template_db,
        ])
        .status()?;
    if !create_status.success() {
        return Err(RunnerError::fail("createdb failed for template database."));
    }

    let template_url = format!("postgres://factory:factory@127.0.0.1:{pg_port}/{template_db}");
    let warmup_log = run_root.join("schema-warmup.log");
    let mut cmd = Command::new(candidate);
    cmd.env("SCARLETT_PARITY_NATIVE_ONLY", "yes")
        .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
        .env("PORT", warmup_port.to_string())
        .env("DATABASE_URL", &template_url)
        .env(
            "FACTORY_CREDENTIAL_ENCRYPTION_KEY",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        )
        .env("FACTORY_STATE_SECRET", "scarlett-isolated-replay")
        .env("SCARLETT_OFFLINE", "true")
        .env("SCARLETT_AUTO_REFRESH_PROVIDERS", "false");
    let mut server = ServerGuard::spawn(cmd, &warmup_log)?;
    wait_for_health(
        warmup_port,
        &mut server,
        Duration::from_secs(120),
        &warmup_log,
    )?;
    server.stop();

    let psql_status = Command::new("psql")
        .args([
            &template_url,
            "-Xq",
            "-v",
            "ON_ERROR_STOP=1",
            "-f",
            &parity_dir
                .join("project-storage-fixtures.sql")
                .to_string_lossy(),
        ])
        .status()?;
    if !psql_status.success() {
        return Err(RunnerError::fail(
            "Failed to load project-storage-fixtures.sql into template DB.",
        ));
    }
    Ok(())
}

fn start_template_server(pgdata: &Path, run_root: &Path, pg_port: &str) -> Result<()> {
    let opts = format!(
        "-h 127.0.0.1 -p {pg_port} -k {}",
        run_root.join("pgsock").display()
    );
    let status = Command::new("pg_ctl")
        .args([
            "-D",
            &pgdata.to_string_lossy(),
            "-w",
            "-t",
            "30",
            "-o",
            &opts,
            "-l",
            &run_root.join("postgres.log").to_string_lossy(),
            "start",
        ])
        .stdout(Stdio::null())
        .status()?;
    if !status.success() {
        eprintln!("{}", tail_file(&run_root.join("postgres.log"), 60));
        return Err(RunnerError::fail("Failed to start template Postgres."));
    }
    Ok(())
}

fn reset_from_template(pg_port: &str, template_db: &str, db_name: &str, log: &Path) -> Result<()> {
    let mut drop_cmd = Command::new("dropdb");
    drop_cmd.args([
        "-h",
        "127.0.0.1",
        "-p",
        pg_port,
        "-U",
        "factory",
        "--if-exists",
        "--force",
        db_name,
    ]);
    if run_status_logged(&mut drop_cmd, log)? != 0 {
        return Err(RunnerError::fail("dropdb failed"));
    }
    let mut create_cmd = Command::new("createdb");
    create_cmd.args([
        "-h",
        "127.0.0.1",
        "-p",
        pg_port,
        "-U",
        "factory",
        "-T",
        template_db,
        db_name,
    ]);
    if run_status_logged(&mut create_cmd, log)? != 0 {
        return Err(RunnerError::fail("createdb from template failed"));
    }
    Ok(())
}

fn reset_empty_db(pg_port: &str, db_name: &str, log: &Path) -> Result<()> {
    let mut drop_cmd = Command::new("dropdb");
    drop_cmd.args([
        "-h",
        "127.0.0.1",
        "-p",
        pg_port,
        "-U",
        "factory",
        "--if-exists",
        "--force",
        db_name,
    ]);
    if run_status_logged(&mut drop_cmd, log)? != 0 {
        return Err(RunnerError::fail("dropdb failed"));
    }
    let mut create_cmd = Command::new("createdb");
    create_cmd.args(["-h", "127.0.0.1", "-p", pg_port, "-U", "factory", db_name]);
    if run_status_logged(&mut create_cmd, log)? != 0 {
        return Err(RunnerError::fail("createdb failed"));
    }
    Ok(())
}

pub fn filter_matches(csv: &str, target: &str) -> bool {
    csv.split(',').any(|item| item.trim() == target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_filter_matches_exact_entry() {
        assert!(filter_matches("api-root,native-http", "api-root"));
        assert!(!filter_matches("api-root,native-http", "api"));
    }
}
