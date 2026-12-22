use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::manifest::{CaseKind, CaseSpec, OracleNorm, load_manifest};
use crate::native_http;
use crate::util::{
    JsonValue, Result, RunnerError, ServerGuard, canonical_existing, copy_dir_recursive,
    ensure_loopback_only_netns, ensure_no_runtime_env_files, env_non_empty, http_request,
    is_executable, port_is_listening, reexec_via_scratch_launcher, repo_root, require_tools,
    sha256_hex, unique_temp_dir, wait_for_health,
};

pub fn list_cases() -> Result<()> {
    let repo = repo_root()?;
    let manifest_path = repo.join("rust/parity/parity-manifest.tsv");
    let specs = load_manifest(&manifest_path)?;
    for spec in specs {
        println!(
            "{}\t{}\tport={}\tinputs={}",
            spec.id,
            spec.kind.as_str(),
            spec.port,
            if spec.inputs.is_empty() {
                "-".to_string()
            } else {
                spec.inputs.join(",")
            }
        );
    }
    Ok(())
}

pub fn run_case_cli(args: &[String]) -> Result<()> {
    if args.is_empty() {
        return Err(RunnerError::usage(
            "usage: parity-runner run-case CASE_ID --lab LAB --candidate BIN [--recorder BIN] [--ui-dist DIR] [--route-generator BIN]",
        ));
    }
    let case_id = args[0].clone();
    let mut lab: Option<PathBuf> = None;
    let mut recorder: Option<PathBuf> = None;
    let mut candidate: Option<PathBuf> = None;
    let mut ui_dist: Option<PathBuf> = None;
    let mut route_generator: Option<PathBuf> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--lab" => {
                i += 1;
                lab = args.get(i).map(PathBuf::from);
            }
            "--recorder" => {
                i += 1;
                recorder = args.get(i).map(PathBuf::from);
            }
            "--candidate" => {
                i += 1;
                candidate = args.get(i).map(PathBuf::from);
            }
            "--ui-dist" => {
                i += 1;
                ui_dist = args.get(i).map(PathBuf::from);
            }
            "--route-generator" => {
                i += 1;
                route_generator = args.get(i).map(PathBuf::from);
            }
            other => {
                return Err(RunnerError::usage(format!("Unknown argument: {other}")));
            }
        }
        i += 1;
    }

    let repo = repo_root()?;
    let parity_dir = repo.join("rust/parity");
    let specs = load_manifest(&parity_dir.join("parity-manifest.tsv"))?;
    let spec = specs
        .into_iter()
        .find(|s| s.id == case_id)
        .ok_or_else(|| RunnerError::usage(format!("Unknown manifest case: {case_id}")))?;

    let ctx = CaseContext {
        repo,
        parity_dir,
        lab: lab.ok_or_else(|| RunnerError::usage("--lab is required"))?,
        recorder,
        candidate: candidate.ok_or_else(|| RunnerError::usage("--candidate is required"))?,
        ui_dist,
        route_generator,
    };

    execute_case(&spec, &ctx)
}

pub struct CaseContext {
    pub repo: PathBuf,
    pub parity_dir: PathBuf,
    pub lab: PathBuf,
    pub recorder: Option<PathBuf>,
    pub candidate: PathBuf,
    pub ui_dist: Option<PathBuf>,
    pub route_generator: Option<PathBuf>,
}

pub fn execute_case(spec: &CaseSpec, ctx: &CaseContext) -> Result<()> {
    match spec.kind {
        CaseKind::NativeHttp => {
            let recorder = ctx
                .recorder
                .as_deref()
                .ok_or_else(|| RunnerError::usage("native-http requires --recorder"))?;
            let ui_dist = ctx
                .ui_dist
                .as_deref()
                .ok_or_else(|| RunnerError::usage("native-http requires --ui-dist"))?;
            native_http::run_with_paths(
                &ctx.parity_dir,
                &ctx.lab,
                recorder,
                &ctx.candidate,
                ui_dist,
            )
        }
        CaseKind::RecorderHttp => execute_recorder_http(spec, ctx),
        CaseKind::RawSocket => execute_raw_socket(spec, ctx),
        CaseKind::HttpOracle => execute_http_oracle_outer(spec, ctx),
    }
}

fn execute_recorder_http(spec: &CaseSpec, ctx: &CaseContext) -> Result<()> {
    let pg_port = env_non_empty("SCARLETT_PARITY_PG_PORT").unwrap_or_else(|| "54339".to_string());
    let db_name =
        env_non_empty("SCARLETT_PARITY_DB").unwrap_or_else(|| "scarlett_rust_parity".to_string());
    let expected_db = format!("postgres://factory:factory@127.0.0.1:{pg_port}/{db_name}");
    if env_non_empty("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Some("yes")
        || env_non_empty("DATABASE_URL").as_deref() != Some(expected_db.as_str())
    {
        return Err(RunnerError::usage(
            "Recorder HTTP replay requires the isolated Scarlett parity database.",
        ));
    }
    ensure_loopback_only_netns()?;

    let lab = canonical_existing(&ctx.lab)?;
    ensure_no_runtime_env_files(&lab)?;
    let recorder = canonical_existing(
        ctx.recorder
            .as_deref()
            .ok_or_else(|| RunnerError::usage("recorder-http case requires --recorder"))?,
    )?;
    let candidate = canonical_existing(&ctx.candidate)?;
    if !is_executable(&candidate) || !is_executable(&recorder) {
        return Err(RunnerError::usage(
            "Candidate and recorder must both be executable.",
        ));
    }

    let tmp_base = env_non_empty("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let root = unique_temp_dir(&tmp_base, &format!("case-{}", spec.id))?;
    let home = root.join("home");
    let recording = root.join("recording");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&recording)?;

    let mut ui_dir: Option<PathBuf> = None;
    if spec.extra_flag("copy_factory_index") {
        let ui = root.join("ui");
        fs::create_dir_all(&ui)?;
        let src_index = ctx
            .ui_dist
            .as_deref()
            .map(|d| d.join("index.html"))
            .filter(|p| p.is_file())
            .or_else(|| {
                let candidate_a = lab.join("src/scarlett/public/factory/index.html");
                candidate_a.is_file().then_some(candidate_a)
            })
            .ok_or_else(|| {
                RunnerError::usage(
                    "copy_factory_index requires --ui-dist with index.html; legacy node_modules UI dist is not supported",
                )
            })?;
        fs::copy(src_index, ui.join("index.html"))?;
        ui_dir = Some(ui);
    }

    for fixture in &spec.fixtures {
        let fixture_path = ctx.parity_dir.join(fixture);
        if fixture_path.extension().and_then(|e| e.to_str()) == Some("sql") {
            let status = Command::new("psql")
                .args([
                    &expected_db,
                    "-Xq",
                    "-v",
                    "ON_ERROR_STOP=1",
                    "-f",
                    &fixture_path.to_string_lossy(),
                ])
                .status()?;
            if !status.success() {
                return Err(RunnerError::fail(format!(
                    "Fixture SQL failed: {}",
                    fixture_path.display()
                )));
            }
        }
    }

    let mut combined_inputs = String::new();
    let mut input_count = 0usize;
    for rel in &spec.inputs {
        let text = fs::read_to_string(ctx.parity_dir.join(rel))?;
        for line in text.lines() {
            if !line.trim().is_empty() {
                combined_inputs.push_str(line);
                combined_inputs.push('\n');
                input_count += 1;
            }
        }
    }
    let inputs_path = root.join("inputs.jsonl");
    fs::write(&inputs_path, &combined_inputs)?;

    if spec.port != 0 && port_is_listening(spec.port) {
        return Err(RunnerError::usage(format!(
            "Port {} is already occupied.",
            spec.port
        )));
    }

    let case_name = spec.extra_str("name").unwrap_or(&spec.id);
    let mut rec_cmd = Command::new(&recorder);
    rec_cmd
        .env("HOME", &home)
        .env("SCARLETT_PARITY_ORIGINAL_ROOT", &lab)
        .env("TZ", "UTC")
        .env("PGOPTIONS", "-c timezone=UTC")
        .env("SCARLETT_TELEMETRY_DISABLED", "1")
        .env("SCARLETT_OFFLINE", "1")
        .env("SCARLETT_AUTO_REFRESH_PROVIDERS", "false")
        .env(
            "FACTORY_CREDENTIAL_ENCRYPTION_KEY",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        )
        .env("FACTORY_STATE_SECRET", format!("scarlett-{}", spec.id));
    if let Some(ui) = &ui_dir {
        rec_cmd.env("SCARLETTCODE_UI_DIST", ui);
    }
    rec_cmd.args([
        "app",
        "record",
        &recording.to_string_lossy(),
        "--name",
        case_name,
        "--http",
        "--no-traps",
        "--inputs",
        &inputs_path.to_string_lossy(),
        "--ready",
        "GET /health",
        "--ready-timeout",
        "120",
    ]);
    if spec.port != 0 {
        rec_cmd.args(["--port", &spec.port.to_string()]);
    }
    rec_cmd
        .env("SCARLETT_PARITY_NATIVE_ONLY", "yes")
        .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
        .env("DATABASE_URL", &expected_db)
        .args(["--", &candidate.to_string_lossy()]);
    let rec_status = rec_cmd.status()?;
    if !rec_status.success() {
        return Err(RunnerError::fail(format!(
            "Original recording failed for {}",
            spec.id
        )));
    }

    let report_path = root.join("replay.json");
    let report_file = fs::File::create(&report_path)?;
    let mut rep_cmd = Command::new(&recorder);
    rep_cmd
        .env("HOME", &home)
        .env("SCARLETT_PARITY_NATIVE_ONLY", "yes")
        .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
        .env("DATABASE_URL", &expected_db)
        .env(
            "FACTORY_CREDENTIAL_ENCRYPTION_KEY",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        )
        .env("FACTORY_STATE_SECRET", format!("scarlett-{}", spec.id));
    if let Some(ui) = &ui_dir {
        rep_cmd.env("SCARLETT_UI_DIST", ui);
    }
    rep_cmd
        .args([
            "app",
            "replay",
            &recording.to_string_lossy(),
            "--build",
            &candidate.to_string_lossy(),
            "--json",
        ])
        .stdout(Stdio::from(report_file));
    let rep_status = rep_cmd.status()?;
    let report_text = fs::read_to_string(&report_path)?;
    if !rep_status.success() {
        eprintln!("{report_text}");
        return Err(RunnerError::fail(format!(
            "Native replay failed for {}",
            spec.id
        )));
    }

    let parsed = JsonValue::parse(&report_text)?;
    let total = parsed.get("total").and_then(JsonValue::as_u64).unwrap_or(0) as usize;
    let passed = parsed
        .get("passed")
        .and_then(JsonValue::as_u64)
        .unwrap_or(0) as usize;
    let fallback_cases = parsed
        .get("fallback")
        .and_then(|f| f.get("cases"))
        .and_then(JsonValue::as_u64)
        .unwrap_or(1);

    let expected = if spec.expected_cases > 0 {
        spec.expected_cases
    } else {
        input_count
    };
    if total != expected || passed != total || fallback_cases != 0 {
        return Err(RunnerError::fail(format!(
            "Case {} failed assertions: total={total} expected={expected} passed={passed} fallback={fallback_cases}",
            spec.id
        )));
    }
    println!(
        "PASS {}: {passed}/{total} exact native responses with zero fallback",
        spec.id
    );
    Ok(())
}

fn execute_raw_socket(spec: &CaseSpec, ctx: &CaseContext) -> Result<()> {
    let candidate = canonical_existing(&ctx.candidate)?;
    if !is_executable(&candidate) {
        return Err(RunnerError::usage(format!(
            "Candidate is not executable: {}",
            candidate.display()
        )));
    }
    let db_url = env_non_empty("DATABASE_URL")
        .ok_or_else(|| RunnerError::usage("Raw-socket replay requires DATABASE_URL."))?;
    let port = env_non_empty("RAW_SOCKET_PORT")
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(if spec.port != 0 { spec.port } else { 44315 });

    if port_is_listening(port) {
        return Err(RunnerError::fail(format!(
            "Port {port} already answers; stop the stray candidate first"
        )));
    }

    let tmp_base = env_non_empty("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let scratch = unique_temp_dir(&tmp_base, "raw-socket")?;
    let log_path = scratch.join("server.log");

    let mut srv_cmd = Command::new(&candidate);
    srv_cmd
        .env("PORT", port.to_string())
        .env("SCARLETT_PARITY_NATIVE_ONLY", "yes")
        .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
        .env("DATABASE_URL", &db_url);
    let mut server = ServerGuard::spawn(srv_cmd, &log_path)?;
    wait_for_health(port, &mut server, Duration::from_secs(30), &log_path)?;

    let check_bin = spec.extra_str("bin").unwrap_or("raw-socket-check");
    let harness_manifest = ctx.repo.join("rust/parity-harness-rs/Cargo.toml");
    let status = Command::new("cargo")
        .args([
            "run",
            "--quiet",
            "--locked",
            "--manifest-path",
            &harness_manifest.to_string_lossy(),
            "--bin",
            check_bin,
            "--",
            &port.to_string(),
            &ctx.parity_dir.to_string_lossy(),
        ])
        .status()?;

    server.stop();
    let _ = fs::remove_dir_all(&scratch);
    if status.success() {
        Ok(())
    } else {
        Err(RunnerError::fail(format!(
            "Raw socket check {check_bin} failed on port {port}"
        )))
    }
}

fn execute_http_oracle_outer(spec: &CaseSpec, ctx: &CaseContext) -> Result<()> {
    let app_source = canonical_existing(&ctx.lab)?;
    ensure_no_runtime_env_files(&app_source)?;
    let binary = canonical_existing(&ctx.candidate)?;
    if !is_executable(&binary) {
        return Err(RunnerError::usage(format!(
            "Rust binary is not executable: {}",
            binary.display()
        )));
    }

    if spec.extra_str("preflight") == Some("route-generator") {
        let generator = ctx
            .route_generator
            .as_deref()
            .ok_or_else(|| RunnerError::usage("Route gate oracle requires --route-generator"))?;
        let status = Command::new(generator)
            .args([
                "--check",
                "--parity-dir",
                &ctx.parity_dir.to_string_lossy(),
                &app_source.to_string_lossy(),
            ])
            .status()?;
        if !status.success() {
            return Err(RunnerError::fail("Route generator preflight check failed."));
        }
    }

    require_tools(&["bwrap", "initdb", "pg_ctl", "createdb", "dropdb"])?;
    let mut forward = vec![
        "run-case".to_string(),
        spec.id.clone(),
        "--lab".to_string(),
        app_source.to_string_lossy().to_string(),
        "--candidate".to_string(),
        binary.to_string_lossy().to_string(),
    ];
    if let Some(rec) = &ctx.recorder {
        forward.push("--recorder".to_string());
        forward.push(rec.to_string_lossy().to_string());
    }
    if let Some(ui) = &ctx.ui_dist {
        forward.push("--ui-dist".to_string());
        forward.push(ui.to_string_lossy().to_string());
    }
    if let Some(rg) = &ctx.route_generator {
        forward.push("--route-generator".to_string());
        forward.push(rg.to_string_lossy().to_string());
    }
    reexec_via_scratch_launcher(&forward)?;

    let tmp_base = env_non_empty("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let lab = unique_temp_dir(&tmp_base, &format!("oracle-{}", spec.id))?;
    let app_copy = lab.join("app");
    let home = lab.join("home");
    let scarlett = lab.join("scarlett");
    let tmp_dir = lab.join("tmp");
    let pgsock = lab.join("pgsock");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&scarlett)?;
    fs::create_dir_all(&tmp_dir)?;
    fs::create_dir_all(&pgsock)?;

    copy_dir_recursive(
        &app_source,
        &app_copy,
        &["node_modules", ".scarlett", ".git", "target"],
    )?;
    fs::create_dir_all(app_copy.join(".scarlett"))?;

    let pgdata = lab.join("pgdata");
    let init_status = Command::new("initdb")
        .args([
            "-D",
            &pgdata.to_string_lossy(),
            "--auth=trust",
            "--username=factory",
        ])
        .stdout(Stdio::null())
        .status()?;
    if !init_status.success() {
        return Err(RunnerError::fail("initdb failed for HTTP oracle."));
    }

    let exe = env::current_exe()?;
    let path_env = env::var("PATH").unwrap_or_default();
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
        &lab.to_string_lossy(),
        &lab.to_string_lossy(),
        "--bind",
        &scarlett.to_string_lossy(),
        &app_copy.join(".scarlett").to_string_lossy(),
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--setenv",
        "PATH",
        &path_env,
        "--setenv",
        "HOME",
        &home.to_string_lossy(),
        "--setenv",
        "TMPDIR",
        &tmp_dir.to_string_lossy(),
        "--setenv",
        "SCARLETT_PARITY_REPO",
        &ctx.repo.to_string_lossy(),
        "--setenv",
        "ORACLE_CASE_ID",
        &spec.id,
        "--setenv",
        "ORACLE_APP",
        &app_copy.to_string_lossy(),
        "--setenv",
        "ORACLE_BINARY",
        &binary.to_string_lossy(),
        "--setenv",
        "ORACLE_LAB",
        &lab.to_string_lossy(),
    ]);
    if let Some(ui) = &ctx.ui_dist {
        bwrap.args(["--setenv", "ORACLE_UI_DIST", &ui.to_string_lossy()]);
    }
    bwrap.arg("--").arg(&exe).arg("run-case-inner");
    let status = bwrap.status()?;
    let _ = fs::remove_dir_all(&lab);
    if status.success() {
        Ok(())
    } else {
        Err(RunnerError::fail(format!(
            "HTTP oracle {} failed.",
            spec.id
        )))
    }
}

pub fn run_case_inner() -> Result<()> {
    let repo = repo_root()?;
    let parity_dir = repo.join("rust/parity");
    let case_id = env_non_empty("ORACLE_CASE_ID")
        .ok_or_else(|| RunnerError::usage("ORACLE_CASE_ID is not set"))?;
    let app = PathBuf::from(
        env_non_empty("ORACLE_APP").ok_or_else(|| RunnerError::usage("ORACLE_APP is not set"))?,
    );
    let binary = PathBuf::from(
        env_non_empty("ORACLE_BINARY")
            .ok_or_else(|| RunnerError::usage("ORACLE_BINARY is not set"))?,
    );
    let lab = PathBuf::from(
        env_non_empty("ORACLE_LAB").ok_or_else(|| RunnerError::usage("ORACLE_LAB is not set"))?,
    );

    let specs = load_manifest(&parity_dir.join("parity-manifest.tsv"))?;
    let spec = specs
        .into_iter()
        .find(|s| s.id == case_id)
        .ok_or_else(|| RunnerError::usage(format!("Unknown manifest case: {case_id}")))?;

    let pg_port = env_non_empty("SCARLETT_PARITY_PG_PORT").unwrap_or_else(|| "54339".to_string());
    let db_name =
        env_non_empty("SCARLETT_PARITY_DB").unwrap_or_else(|| "scarlett_rust_parity".to_string());
    let app_port = if spec.port != 0 { spec.port } else { 4127 };

    let pgdata = lab.join("pgdata");
    let pgsock = lab.join("pgsock");
    let pg_start = Command::new("pg_ctl")
        .args([
            "-D",
            &pgdata.to_string_lossy(),
            "-w",
            "-t",
            "10",
            "-o",
            &format!("-h 127.0.0.1 -p {pg_port} -k {}", pgsock.display()),
            "-l",
            &lab.join("pg.log").to_string_lossy(),
            "start",
        ])
        .stdout(Stdio::null())
        .status()?;
    if !pg_start.success() {
        return Err(RunnerError::fail("Failed to start oracle Postgres."));
    }

    let _ = app;
    let result = run_http_oracle_comparisons(
        &spec,
        &parity_dir,
        &binary,
        &lab,
        &pg_port,
        &db_name,
        app_port,
    );

    let _ = Command::new("pg_ctl")
        .args(["-D", &pgdata.to_string_lossy(), "-w", "stop", "-m", "fast"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    result
}

#[allow(clippy::too_many_arguments)]
fn run_http_oracle_comparisons(
    spec: &CaseSpec,
    parity_dir: &Path,
    binary: &Path,
    lab: &Path,
    pg_port: &str,
    db_name: &str,
    app_port: u16,
) -> Result<()> {
    let mut ui_dist_opt: Option<PathBuf> = env_non_empty("ORACLE_UI_DIST").map(PathBuf::from);
    if let Some(tpl) = spec.extra_str("ui_template") {
        let dir = lab.join("ui-dist");
        fs::create_dir_all(&dir)?;
        fs::copy(parity_dir.join(tpl), dir.join("index.html"))?;
        ui_dist_opt = Some(dir);
    }

    let modes: Vec<&str> = spec
        .extra_str("modes")
        .unwrap_or("original,native")
        .split(',')
        .collect();

    let mut request_lines = Vec::new();
    for rel in &spec.inputs {
        let text = fs::read_to_string(parity_dir.join(rel))?;
        for line in text.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                request_lines.push(trimmed.to_string());
            }
        }
    }

    let mut recorded_by_mode: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for mode in &modes {
        let _ = Command::new("dropdb")
            .args([
                "-h",
                "127.0.0.1",
                "-p",
                pg_port,
                "-U",
                "factory",
                "--if-exists",
                db_name,
            ])
            .status();
        let created = Command::new("createdb")
            .args(["-h", "127.0.0.1", "-p", pg_port, "-U", "factory", db_name])
            .status()?;
        if !created.success() {
            return Err(RunnerError::fail("createdb failed in oracle"));
        }

        if *mode == "native-ui" && ui_dist_opt.is_none() {
            return Err(RunnerError::usage(
                "Oracle mode native-ui requires --ui-dist or ui_template",
            ));
        }
        let log_path = lab.join(format!("{mode}.log"));
        let cmd = build_oracle_server_cmd(
            mode,
            binary,
            lab,
            pg_port,
            db_name,
            app_port,
            ui_dist_opt.as_deref(),
        );
        let mut server = ServerGuard::spawn(cmd, &log_path)?;
        wait_for_health(app_port, &mut server, Duration::from_secs(60), &log_path)?;

        let mut records = Vec::with_capacity(request_lines.len());
        for raw_req in &request_lines {
            let req_val = JsonValue::parse(raw_req)?;
            let rec = execute_oracle_request(app_port, &req_val, &spec.norm)?;
            records.push(rec);
        }
        server.stop();
        recorded_by_mode.insert((*mode).to_string(), records);
    }

    let original = recorded_by_mode
        .get("original")
        .ok_or_else(|| RunnerError::fail("Oracle missing original baseline records"))?;
    for (mode, records) in &recorded_by_mode {
        if mode == "original" {
            continue;
        }
        compare_oracle_records(
            &spec.id,
            mode,
            original,
            records,
            spec.extra_flag("spa_strip_charset") && mode == "native-ui",
        )?;
    }

    println!("PASS {} ({} cases)", spec.id, original.len());
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_oracle_server_cmd(
    mode: &str,
    binary: &Path,
    lab: &Path,
    pg_port: &str,
    db_name: &str,
    app_port: u16,
    ui_dist: Option<&Path>,
) -> Command {
    let db_url = format!("postgres://factory:factory@127.0.0.1:{pg_port}/{db_name}");
    let mut cmd = Command::new(binary);
    cmd.env_clear()
        .env("PATH", "/nonexistent")
        .env("HOME", lab.join("home"))
        .env("DATABASE_URL", &db_url)
        .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
        .env("SCARLETT_PARITY_NATIVE_ONLY", "yes")
        .env(
            "FACTORY_CREDENTIAL_ENCRYPTION_KEY",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        )
        .env("FACTORY_STATE_SECRET", "oracle-local-only")
        .env("PORT", app_port.to_string());
    if mode == "native-ui"
        && let Some(ui) = ui_dist
    {
        cmd.env("SCARLETT_UI_DIST", ui);
    }
    cmd
}

fn execute_oracle_request(port: u16, req_val: &JsonValue, norm: &OracleNorm) -> Result<String> {
    let name = req_val
        .get("name")
        .and_then(JsonValue::as_str)
        .unwrap_or("unnamed");
    let method = req_val
        .get("method")
        .and_then(JsonValue::as_str)
        .unwrap_or("GET");
    let path = req_val
        .get("path")
        .and_then(JsonValue::as_str)
        .unwrap_or("/");
    let body_str = req_val.get("body").and_then(JsonValue::as_str);

    let mut headers = Vec::new();
    if let Some(obj) = req_val.get("headers").and_then(JsonValue::as_object) {
        for (k, v) in obj {
            if let Some(vs) = v.as_str() {
                headers.push((k.clone(), vs.to_string()));
            }
        }
    }
    if let Some(pairs) = req_val.get("headerPairs").and_then(JsonValue::as_array) {
        for pair in pairs {
            if let Some(arr) = pair.as_array()
                && arr.len() == 2
                && let (Some(k), Some(v)) = (arr[0].as_str(), arr[1].as_str())
            {
                headers.push((k.to_string(), v.to_string()));
            }
        }
    }

    let resp = http_request(
        port,
        method,
        path,
        &headers,
        body_str.map(str::as_bytes),
        Duration::from_secs(60),
    )?;

    let mut filtered_headers = BTreeMap::new();
    for (k, v) in resp.headers {
        if k == "content-type"
            || k == "location"
            || k == "vary"
            || k == "allow"
            || k.starts_with("access-control-")
        {
            filtered_headers.insert(k, JsonValue::Str(v));
        }
    }

    let body_json = match norm {
        OracleNorm::HeadersSha256 => JsonValue::Str(sha256_hex(&resp.body)),
        OracleNorm::None | OracleNorm::UuidTimestamp => {
            if resp.body.is_empty() {
                JsonValue::Null
            } else {
                let text = String::from_utf8_lossy(&resp.body).to_string();
                match JsonValue::parse(&text) {
                    Ok(v) if matches!(norm, OracleNorm::UuidTimestamp) => {
                        v.normalize_uuids_and_timestamps()
                    }
                    Ok(v) => v,
                    Err(_) => JsonValue::Str(text),
                }
            }
        }
    };

    let mut record = BTreeMap::new();
    record.insert("name".to_string(), JsonValue::Str(name.to_string()));
    record.insert(
        "status".to_string(),
        JsonValue::Number(resp.status.to_string()),
    );
    record.insert("headers".to_string(), JsonValue::Object(filtered_headers));
    record.insert("body".to_string(), body_json);
    Ok(JsonValue::Object(record).to_canonical_string())
}

fn compare_oracle_records(
    case_id: &str,
    mode: &str,
    original: &[String],
    candidate: &[String],
    strip_spa_charset: bool,
) -> Result<()> {
    if original.len() != candidate.len() {
        return Err(RunnerError::fail(format!(
            "Oracle {case_id} ({mode}) length mismatch: original={} candidate={}",
            original.len(),
            candidate.len()
        )));
    }
    for (idx, (orig, cand)) in original.iter().zip(candidate.iter()).enumerate() {
        let (a, b) = if strip_spa_charset {
            (
                orig.replace("; charset=utf-8", ""),
                cand.replace("; charset=utf-8", ""),
            )
        } else {
            (orig.clone(), cand.clone())
        };
        if a != b {
            return Err(RunnerError::fail(format!(
                "Oracle {case_id} ({mode}) diverged at index {idx}:\n  original:  {a}\n  candidate: {b}"
            )));
        }
    }
    Ok(())
}
