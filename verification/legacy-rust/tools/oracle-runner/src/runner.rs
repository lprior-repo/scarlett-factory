use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::http::{HttpRequestSpec, format_recorded_response, send_request, wait_for_health};
use crate::json::{JsonValue, canonicalize_jsonl, parse_json};
use crate::manifest::{OracleManifest, OracleMode, OracleSpec, PgEndpoint};

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub app_dir: PathBuf,
    pub binary_path: PathBuf,
    pub parity_dir: PathBuf,
    pub inner: bool,
    pub lab_dir: Option<PathBuf>,
}

pub fn check_no_runtime_env_files(app_dir: &Path) -> Result<(), String> {
    let entries = fs::read_dir(app_dir)
        .map_err(|err| format!("failed to read app dir {}: {err}", app_dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("failed to read dir entry: {err}"))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with(".env") && name_str != ".env.example" {
            return Err(format!(
                "refusing runtime env file: {}",
                entry.path().display()
            ));
        }
    }
    Ok(())
}

pub fn check_executable(path: &Path) -> Result<(), String> {
    let meta =
        fs::metadata(path).map_err(|err| format!("binary not found {}: {err}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("binary is not a regular file: {}", path.display()));
    }
    if meta.permissions().mode() & 0o111 == 0 {
        return Err(format!("binary is not executable: {}", path.display()));
    }
    Ok(())
}

pub fn find_in_path(tool: &str, path_var: &str) -> Option<PathBuf> {
    for dir in env::split_paths(path_var) {
        let candidate = dir.join(tool);
        if let Ok(meta) = fs::metadata(&candidate)
            && meta.is_file()
            && (meta.permissions().mode() & 0o111 != 0)
        {
            return Some(candidate);
        }
    }
    None
}

pub fn check_required_tools(spec: &OracleSpec, path_var: &str) -> Result<(), String> {
    for tool in &spec.required_tools {
        if find_in_path(tool, path_var).is_none() {
            return Err(format!("missing required tool: {tool}"));
        }
    }
    Ok(())
}

pub fn expand_lab_placeholder(value: &str, lab_dir: &Path) -> String {
    value.replace("$LAB", &lab_dir.to_string_lossy())
}

pub fn build_original_env(
    spec: &OracleSpec,
    lab_dir: &Path,
    path_var: &str,
) -> BTreeMap<String, String> {
    let mut env_map = BTreeMap::new();
    env_map.insert("PATH".to_string(), path_var.to_string());
    env_map.insert(
        "HOME".to_string(),
        lab_dir.join("home").to_string_lossy().into_owned(),
    );
    env_map.insert("PGHOST".to_string(), "127.0.0.1".to_string());
    if let PgEndpoint::Tcp(port) = spec.pg_endpoint {
        env_map.insert("PGPORT".to_string(), port.to_string());
    }
    env_map.insert("PGUSER".to_string(), "factory".to_string());
    env_map.insert(
        "DATABASE_URL".to_string(),
        spec.pg_endpoint.format_database_url(&spec.db_name, false),
    );
    env_map.insert("HOST".to_string(), "127.0.0.1".to_string());
    if let Some(app_port) = spec.app_port {
        env_map.insert("PORT".to_string(), app_port.to_string());
    }
    for (k, v) in &spec.env_vars {
        if k == "SCARLETT_PARITY_NATIVE_ONLY" {
            continue;
        }
        env_map.insert(k.clone(), expand_lab_placeholder(v, lab_dir));
    }
    env_map
}

pub fn build_native_env(spec: &OracleSpec, lab_dir: &Path) -> BTreeMap<String, String> {
    let mut env_map = BTreeMap::new();
    env_map.insert("PATH".to_string(), "/nonexistent".to_string());
    env_map.insert(
        "HOME".to_string(),
        lab_dir.join("home").to_string_lossy().into_owned(),
    );
    env_map.insert(
        "DATABASE_URL".to_string(),
        spec.pg_endpoint.format_database_url(&spec.db_name, true),
    );
    env_map.insert(
        "SCARLETT_PARITY_DISPOSABLE_DB".to_string(),
        "yes".to_string(),
    );
    env_map.insert("SCARLETT_PARITY_NATIVE_ONLY".to_string(), "yes".to_string());
    if let Some(app_port) = spec.app_port {
        env_map.insert("PORT".to_string(), app_port.to_string());
    }
    for (k, v) in &spec.env_vars {
        if k == "SCARLETT_TELEMETRY_DISABLED"
            || k == "SCARLETT_AUTO_REFRESH_PROVIDERS"
            || k == "FACTORY_STATE_SECRET"
        {
            continue;
        }
        env_map.insert(k.clone(), expand_lab_placeholder(v, lab_dir));
    }
    env_map
}

pub fn build_bwrap_args(
    spec: &OracleSpec,
    self_exe: &Path,
    opts: &RunOptions,
    lab_dir: &Path,
    path_var: &str,
) -> Vec<String> {
    let mut args = vec![
        "--unshare-net".to_string(),
        "--unshare-pid".to_string(),
        "--die-with-parent".to_string(),
        "--clearenv".to_string(),
        "--ro-bind".to_string(),
        "/".to_string(),
        "/".to_string(),
        "--bind".to_string(),
        lab_dir.to_string_lossy().into_owned(),
        lab_dir.to_string_lossy().into_owned(),
    ];
    if spec.mode != OracleMode::TestBinary {
        args.push("--bind".to_string());
        args.push(lab_dir.join("scarlett").to_string_lossy().into_owned());
        args.push(
            opts.app_dir
                .join(".scarlett")
                .to_string_lossy()
                .into_owned(),
        );
    }
    args.extend([
        "--proc".to_string(),
        "/proc".to_string(),
        "--dev".to_string(),
        "/dev".to_string(),
        "--setenv".to_string(),
        "PATH".to_string(),
        path_var.to_string(),
        "--setenv".to_string(),
        "HOME".to_string(),
        lab_dir.join("home").to_string_lossy().into_owned(),
        "--setenv".to_string(),
        "TMPDIR".to_string(),
        lab_dir.join("tmp").to_string_lossy().into_owned(),
        self_exe.to_string_lossy().into_owned(),
        "run".to_string(),
        spec.id.clone(),
        opts.app_dir.to_string_lossy().into_owned(),
        opts.binary_path.to_string_lossy().into_owned(),
        "--parity-dir".to_string(),
        opts.parity_dir.to_string_lossy().into_owned(),
        "--lab-dir".to_string(),
        lab_dir.to_string_lossy().into_owned(),
        "--inner".to_string(),
    ]);
    args
}

pub fn compare_jsonl_streams(original: &str, native: &str) -> Result<(), String> {
    let orig_lines = canonicalize_jsonl(original)?;
    let nat_lines = canonicalize_jsonl(native)?;
    if orig_lines == nat_lines {
        return Ok(());
    }
    let mut report = format!(
        "JSONL parity mismatch: original has {} records, native has {} records\n",
        orig_lines.len(),
        nat_lines.len()
    );
    let max_len = orig_lines.len().max(nat_lines.len());
    for idx in 0..max_len {
        let a = orig_lines
            .get(idx)
            .map(String::as_str)
            .unwrap_or("<missing>");
        let b = nat_lines
            .get(idx)
            .map(String::as_str)
            .unwrap_or("<missing>");
        if a != b {
            report.push_str(&format!("line {}:\n- {a}\n+ {b}\n", idx + 1));
        }
    }
    Err(report)
}

pub fn format_execution_plan(spec: &OracleSpec, opts: &RunOptions, lab_dir: &Path) -> String {
    let mut out = String::new();
    out.push_str(&format!("oracle: {}\n", spec.id));
    out.push_str(&format!("legacy_script: {}\n", spec.legacy_script));
    out.push_str(&format!("mode: {}\n", spec.mode));
    out.push_str(&format!("target: {}\n", spec.target));
    out.push_str(&format!("db_name: {}\n", spec.db_name));
    out.push_str(&format!(
        "database_url: {}\n",
        spec.pg_endpoint.format_database_url(&spec.db_name, false)
    ));
    if let Some(port) = spec.app_port {
        out.push_str(&format!("app_port: {port}\n"));
    }
    out.push_str(&format!("fixtures: {}\n", spec.fixtures.join(", ")));
    out.push_str(&format!("flags: {}\n", spec.flags.join(", ")));
    out.push_str(&format!(
        "required_tools: {}\n",
        spec.required_tools.join(", ")
    ));
    out.push_str(&format!("app_dir: {}\n", opts.app_dir.display()));
    out.push_str(&format!("binary_path: {}\n", opts.binary_path.display()));
    out.push_str(&format!("parity_dir: {}\n", opts.parity_dir.display()));
    out.push_str(&format!("lab_dir: {}\n", lab_dir.display()));
    out
}

pub fn run_oracle(manifest: &OracleManifest, id: &str, opts: &RunOptions) -> Result<(), String> {
    let spec = manifest.resolve_effective(id)?;
    let path_var = env::var("PATH").unwrap_or_default();

    if !opts.inner {
        check_executable(&opts.binary_path)?;
        if spec.mode != OracleMode::TestBinary {
            check_no_runtime_env_files(&opts.app_dir)?;
        }
        check_required_tools(&spec, &path_var)?;

        let lab_dir = match &opts.lab_dir {
            Some(dir) => dir.clone(),
            None => create_temp_lab_dir(&spec.id)?,
        };
        prepare_lab_directories(&spec, &lab_dir)?;

        let self_exe = env::current_exe()
            .map_err(|err| format!("failed to locate current executable: {err}"))?;
        let bwrap_args = build_bwrap_args(&spec, &self_exe, opts, &lab_dir, &path_var);
        let status = Command::new("bwrap")
            .args(&bwrap_args)
            .status()
            .map_err(|err| format!("failed to execute bwrap: {err}"))?;
        if !status.success() {
            return Err(format!("oracle '{}' failed with status {status}", spec.id));
        }
        return Ok(());
    }

    let lab_dir = opts
        .lab_dir
        .clone()
        .ok_or_else(|| "--inner requires --lab-dir".to_string())?;
    run_inner(&spec, opts, &lab_dir, &path_var)
}

fn create_temp_lab_dir(oracle_id: &str) -> Result<PathBuf, String> {
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let dir = base.join(format!("oracle-{oracle_id}-{pid}-{stamp}"));
    fs::create_dir_all(&dir)
        .map_err(|err| format!("failed to create lab dir {}: {err}", dir.display()))?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
        .map_err(|err| format!("failed to chmod lab dir: {err}"))?;
    Ok(dir)
}

fn prepare_lab_directories(spec: &OracleSpec, lab_dir: &Path) -> Result<(), String> {
    for sub in ["home", "pgsock", "scarlett", "tmp"] {
        fs::create_dir_all(lab_dir.join(sub))
            .map_err(|err| format!("failed to create lab/{sub}: {err}"))?;
    }
    let pgdata = lab_dir.join("pgdata");
    if !pgdata.exists() && spec.has_flag("initdb") {
        let status = Command::new("initdb")
            .args([
                "-D",
                &pgdata.to_string_lossy(),
                "--auth=trust",
                "--username=factory",
            ])
            .stdout(Stdio::null())
            .status()
            .map_err(|err| format!("failed to run initdb: {err}"))?;
        if !status.success() {
            return Err(format!("initdb failed with status {status}"));
        }
    }
    if spec.has_flag("openssl_key") {
        let key_path = lab_dir.join("app-key.pem");
        let status = Command::new("openssl")
            .args(["genrsa", "-out", &key_path.to_string_lossy(), "2048"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|err| format!("failed to run openssl genrsa: {err}"))?;
        if !status.success() {
            return Err(format!("openssl genrsa failed with status {status}"));
        }
    }
    Ok(())
}

struct PgGuard {
    pgdata: PathBuf,
}

impl Drop for PgGuard {
    fn drop(&mut self) {
        let _ = Command::new("pg_ctl")
            .args([
                "-D",
                &self.pgdata.to_string_lossy(),
                "-w",
                "stop",
                "-m",
                "fast",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

struct ChildGuard {
    child: Child,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_postgres(spec: &OracleSpec, lab_dir: &Path) -> Result<PgGuard, String> {
    let pgdata = lab_dir.join("pgdata");
    let pgsock = lab_dir.join("pgsock");
    let pglog = lab_dir.join("pg.log");
    let opts = match spec.pg_endpoint {
        PgEndpoint::Tcp(port) => format!("-h 127.0.0.1 -p {port} -k {}", pgsock.display()),
        PgEndpoint::UnixSocket => format!("-h '' -k {}", pgsock.display()),
    };
    let status = Command::new("pg_ctl")
        .args([
            "-D",
            &pgdata.to_string_lossy(),
            "-w",
            "-t",
            "10",
            "-o",
            &opts,
            "-l",
            &pglog.to_string_lossy(),
            "start",
        ])
        .stdout(Stdio::null())
        .status()
        .map_err(|err| format!("failed to start postgres: {err}"))?;
    if !status.success() {
        return Err(format!("pg_ctl start failed with status {status}"));
    }
    Ok(PgGuard { pgdata })
}

fn recreate_database(spec: &OracleSpec, lab_dir: &Path) -> Result<(), String> {
    let mut base_args = Vec::new();
    match spec.pg_endpoint {
        PgEndpoint::Tcp(port) => {
            base_args.push("-h".to_string());
            base_args.push("127.0.0.1".to_string());
            base_args.push("-p".to_string());
            base_args.push(port.to_string());
        }
        PgEndpoint::UnixSocket => {
            base_args.push("-h".to_string());
            base_args.push(lab_dir.join("pgsock").to_string_lossy().into_owned());
        }
    }
    base_args.push("-U".to_string());
    base_args.push("factory".to_string());

    let _ = Command::new("dropdb")
        .args(&base_args)
        .arg("--if-exists")
        .arg(&spec.db_name)
        .status();

    let status = Command::new("createdb")
        .args(&base_args)
        .arg(&spec.db_name)
        .status()
        .map_err(|err| format!("failed to run createdb: {err}"))?;
    if !status.success() {
        return Err(format!("createdb failed with status {status}"));
    }
    Ok(())
}

fn run_inner(
    spec: &OracleSpec,
    opts: &RunOptions,
    lab_dir: &Path,
    path_var: &str,
) -> Result<(), String> {
    let _pg = start_postgres(spec, lab_dir)?;

    if spec.mode == OracleMode::TestBinary {
        return run_test_binary_oracle(spec, opts, lab_dir);
    }

    let app_port = spec.app_port.unwrap_or(4127);
    let inputs = load_jsonl_inputs(spec, &opts.parity_dir)?;
    let header_allowlist = if spec.headers.is_empty() {
        vec![
            "content-type".to_string(),
            "vary".to_string(),
            "access-control-*".to_string(),
        ]
    } else {
        spec.headers.clone()
    };

    let original_out = run_http_phase(
        spec,
        opts,
        lab_dir,
        path_var,
        app_port,
        true,
        &inputs,
        &header_allowlist,
    )?;
    let native_out = run_http_phase(
        spec,
        opts,
        lab_dir,
        path_var,
        app_port,
        false,
        &inputs,
        &header_allowlist,
    )?;

    compare_jsonl_streams(&original_out, &native_out)?;
    print!("{original_out}");
    Ok(())
}

fn run_test_binary_oracle(
    spec: &OracleSpec,
    opts: &RunOptions,
    lab_dir: &Path,
) -> Result<(), String> {
    recreate_database(spec, lab_dir)?;
    let mut env_map = BTreeMap::new();
    for (k, v) in &spec.env_vars {
        env_map.insert(k.clone(), expand_lab_placeholder(v, lab_dir));
    }

    for fixture in &spec.fixtures {
        if fixture.ends_with(".jsonl") {
            let src = resolve_fixture_path(&opts.parity_dir, fixture);
            let raw = fs::read_to_string(&src)
                .map_err(|err| format!("failed to read fixture {}: {err}", src.display()))?;
            if spec.id == "factory-model-credential-reads-oracle" {
                let mut items = Vec::new();
                for line in raw.lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        items.push(parse_json(trimmed)?);
                    }
                }
                let dst = lab_dir.join("receipts.json");
                fs::write(&dst, JsonValue::Array(items).to_canonical_string())
                    .map_err(|err| format!("failed to write {}: {err}", dst.display()))?;
                env_map.insert(
                    "SCARLETT_CREDENTIAL_READ_RECEIPTS".to_string(),
                    dst.to_string_lossy().into_owned(),
                );
            } else {
                let dst = lab_dir.join("receipts.jsonl");
                fs::write(&dst, raw)
                    .map_err(|err| format!("failed to write {}: {err}", dst.display()))?;
                env_map.insert(
                    "SCARLETT_SESSION_POLICY_RECEIPTS".to_string(),
                    dst.to_string_lossy().into_owned(),
                );
            }
        }
    }

    let list_out = Command::new(&opts.binary_path)
        .args([&spec.target, "--list"])
        .envs(&env_map)
        .output()
        .map_err(|err| {
            format!(
                "failed to list tests in {}: {err}",
                opts.binary_path.display()
            )
        })?;
    let list_stdout = String::from_utf8_lossy(&list_out.stdout);
    let expected_marker = format!("{}: test", spec.target);
    if !list_stdout
        .lines()
        .any(|l| l.trim().ends_with(&expected_marker))
    {
        return Err(format!(
            "test '{}' not found in {}",
            spec.target,
            opts.binary_path.display()
        ));
    }

    let status = Command::new(&opts.binary_path)
        .args([&spec.target, "--ignored", "--nocapture"])
        .envs(&env_map)
        .status()
        .map_err(|err| format!("failed to run test '{}': {err}", spec.target))?;
    if !status.success() {
        return Err(format!(
            "test '{}' exited with status {status}",
            spec.target
        ));
    }
    Ok(())
}

fn resolve_fixture_path(parity_dir: &Path, fixture: &str) -> PathBuf {
    if Path::new(fixture).starts_with("crates/scarlett-server/assets") {
        // The manifest names application assets from the workspace root, not rust/parity.
        let parent = parity_dir.parent().unwrap_or(parity_dir);
        let root = if parent.ends_with("rust") {
            parent.parent().unwrap_or(parent)
        } else {
            parent
        };
        return root.join(fixture);
    }
    parity_dir.join(fixture)
}

fn load_jsonl_inputs(spec: &OracleSpec, parity_dir: &Path) -> Result<Vec<HttpRequestSpec>, String> {
    let mut requests = Vec::new();
    for fixture in spec.jsonl_fixtures() {
        let path = resolve_fixture_path(parity_dir, fixture);
        if !path.exists() {
            return Err(format!(
                "fixture {} not found under {} (oracle '{}'): refusing to run with missing inputs",
                fixture,
                parity_dir.display(),
                spec.id
            ));
        }
        let raw = fs::read_to_string(&path)
            .map_err(|err| format!("failed to read fixture {}: {err}", path.display()))?;
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            requests.push(HttpRequestSpec::from_jsonl_line(trimmed)?);
        }
    }
    Ok(requests)
}

#[allow(clippy::too_many_arguments)]
fn run_http_phase(
    spec: &OracleSpec,
    opts: &RunOptions,
    lab_dir: &Path,
    path_var: &str,
    app_port: u16,
    is_original: bool,
    inputs: &[HttpRequestSpec],
    header_allowlist: &[String],
) -> Result<String, String> {
    recreate_database(spec, lab_dir)?;
    apply_sql_fixtures(spec, &opts.parity_dir, lab_dir)?;
    let log_name = if is_original {
        "original.log"
    } else {
        "native.log"
    };
    let log_file = fs::File::create(lab_dir.join(log_name))
        .map_err(|err| format!("failed to create {log_name}: {err}"))?;
    let log_err = log_file
        .try_clone()
        .map_err(|err| format!("failed to clone {log_name}: {err}"))?;

    let mut cmd = Command::new(&opts.binary_path);
    cmd.env_clear();
    if is_original {
        cmd.envs(build_original_env(spec, lab_dir, path_var));
    } else {
        cmd.envs(build_native_env(spec, lab_dir));
    }

    if spec.has_flag("openssl_key") {
        let pem = fs::read_to_string(lab_dir.join("app-key.pem"))
            .map_err(|err| format!("failed to read app-key.pem: {err}"))?;
        cmd.env("GITHUB_APP_PRIVATE_KEY", pem);
    }

    let child = cmd
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err))
        .spawn()
        .map_err(|err| format!("failed to spawn server process: {err}"))?;
    let _guard = ChildGuard { child };

    wait_for_health("127.0.0.1", app_port, Duration::from_secs(60))?;

    let mut output = String::new();
    for req in inputs {
        let resp = send_request("127.0.0.1", app_port, req, Duration::from_secs(60))?;
        let recorded = format_recorded_response(req, &resp, header_allowlist);
        output.push_str(&recorded.to_canonical_string());
        output.push('\n');
    }

    let out_name = if is_original {
        "original.jsonl"
    } else {
        "native.jsonl"
    };
    let mut f = fs::File::create(lab_dir.join(out_name))
        .map_err(|err| format!("failed to write {out_name}: {err}"))?;
    f.write_all(output.as_bytes())
        .map_err(|err| format!("failed to flush {out_name}: {err}"))?;

    Ok(output)
}

fn apply_sql_fixtures(spec: &OracleSpec, parity_dir: &Path, lab_dir: &Path) -> Result<(), String> {
    for sql_rel in spec.sql_fixtures() {
        let sql_path = resolve_fixture_path(parity_dir, sql_rel);
        if !sql_path.exists() {
            return Err(format!(
                "sql fixture {} not found under {} (oracle '{}'): refusing to seed a partial database",
                sql_rel,
                parity_dir.display(),
                spec.id
            ));
        }
        let mut cmd = Command::new("psql");
        match spec.pg_endpoint {
            PgEndpoint::Tcp(port) => {
                cmd.args(["-h", "127.0.0.1", "-p", &port.to_string()]);
            }
            PgEndpoint::UnixSocket => {
                cmd.args(["-h", &lab_dir.join("pgsock").to_string_lossy()]);
            }
        }
        let status = cmd
            .args([
                "-U",
                "factory",
                "-d",
                &spec.db_name,
                "-Xq",
                "-v",
                "ON_ERROR_STOP=1",
                "-f",
                &sql_path.to_string_lossy(),
            ])
            .status()
            .map_err(|err| format!("failed to run psql for {}: {err}", sql_path.display()))?;
        if !status.success() {
            return Err(format!(
                "psql failed for {} with status {status}",
                sql_path.display()
            ));
        }
    }
    Ok(())
}
