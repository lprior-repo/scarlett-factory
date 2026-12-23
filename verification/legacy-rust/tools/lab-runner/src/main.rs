use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create(base: &Path, prefix: &str) -> Result<Self, String> {
        fs::create_dir_all(base)
            .map_err(|err| format!("failed to create {}: {err}", base.display()))?;
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for _ in 0..64 {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = base.join(format!("{prefix}{pid}-{nanos}-{seq}"));
            match fs::create_dir(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(format!("failed to create {}: {err}", candidate.display()));
                }
            }
        }
        Err(format!(
            "failed to allocate unique temp directory under {}",
            base.display()
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct PgStopGuard {
    data_dir: PathBuf,
    mode: &'static str,
    wait: bool,
}

impl Drop for PgStopGuard {
    fn drop(&mut self) {
        let mut cmd = Command::new("pg_ctl");
        cmd.arg("-D").arg(&self.data_dir);
        if self.wait {
            cmd.arg("-w");
        }
        cmd.arg("-m")
            .arg(self.mode)
            .arg("stop")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = cmd.status();
    }
}

enum AppError {
    Message(String),
    Exit(u8),
}

impl AppError {
    fn msg(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }
}

impl From<String> for AppError {
    fn from(value: String) -> Self {
        Self::Message(value)
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(AppError::Exit(code)) => ExitCode::from(code),
        Err(AppError::Message(message)) => {
            eprintln!("{message}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<u8, AppError> {
    let mut args = env::args_os();
    let _program = args.next();
    let Some(subcommand) = args.next() else {
        print_usage();
        return Err(AppError::Exit(2));
    };
    let rest: Vec<OsString> = args.collect();
    match subcommand.to_string_lossy().as_ref() {
        "pg-lab" => cmd_pg_lab(&rest),
        "turn-pg-lab" => cmd_turn_pg_lab(&rest),
        "embed-pg-lab" => cmd_embed_pg_lab(&rest),
        "collation-fetch" => cmd_collation_fetch(&rest),
        "collation-fuzz" => cmd_collation_fuzz(&rest),
        "collation-verify" => cmd_collation_verify(&rest),
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(0)
        }
        other => {
            eprintln!("unknown subcommand: {other}");
            print_usage();
            Err(AppError::Exit(2))
        }
    }
}

fn print_usage() {
    eprintln!("Usage: lab-runner <subcommand> [args...]");
    eprintln!("Subcommands:");
    eprintln!("  pg-lab <CRATE_DIR> [cargo test args...]");
    eprintln!("  turn-pg-lab [--crate <CRATE_DIR>]");
    eprintln!("  embed-pg-lab <COMMAND> [args...]");
    eprintln!("  collation-fetch <INPUT_ROOT> [--checksums <PATH>]");
    eprintln!("  collation-fuzz <OUT_TSV> [NODE_BIN]");
    eprintln!("  collation-verify <BLOB> <CORPUS>");
}

fn exit_code_from_status(status: std::process::ExitStatus) -> u8 {
    match status.code() {
        Some(code) => u8::try_from(code).unwrap_or(1),
        None => 1,
    }
}

fn is_executable(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(meta) => meta.is_file() && (meta.permissions().mode() & 0o111) != 0,
        Err(_) => false,
    }
}

fn env_var_non_empty(name: &str) -> Option<String> {
    env::var(name).ok().filter(|val| !val.is_empty())
}

fn home_dir() -> Result<PathBuf, AppError> {
    env_var_non_empty("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| AppError::msg("HOME environment variable is not set"))
}

fn tmp_base() -> PathBuf {
    env_var_non_empty("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn tail_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(count);
    lines[start..].join("\n")
}

fn run_logged(cmd: &mut Command, log_path: &Path) -> Result<bool, AppError> {
    let output = cmd
        .output()
        .map_err(|err| AppError::msg(format!("failed to spawn command: {err}")))?;
    let mut combined = Vec::with_capacity(output.stdout.len() + output.stderr.len());
    combined.extend_from_slice(&output.stdout);
    combined.extend_from_slice(&output.stderr);
    fs::write(log_path, &combined)
        .map_err(|err| AppError::msg(format!("failed to write {}: {err}", log_path.display())))?;
    Ok(output.status.success())
}

fn cmd_pg_lab(args: &[OsString]) -> Result<u8, AppError> {
    if args.is_empty() {
        eprintln!("Usage: lab-runner pg-lab CRATE_DIR [cargo test args...]");
        return Err(AppError::Exit(2));
    }

    if env_var_non_empty("PG_LAB_INSIDE").is_none() {
        let home = home_dir()?;
        let netns = env_var_non_empty("PG_LAB_NETNS")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("src/scarlett-port-lab/netns-run"));
        if !is_executable(&netns) {
            eprintln!(
                "netns helper not found: {} (set PG_LAB_NETNS)",
                netns.display()
            );
            return Err(AppError::Exit(2));
        }
        let self_exe = env::current_exe()
            .map_err(|err| AppError::msg(format!("failed to resolve current executable: {err}")))?;
        let status = Command::new(&netns)
            .arg(&self_exe)
            .arg("pg-lab")
            .args(args)
            .env("PG_LAB_INSIDE", "1")
            .status()
            .map_err(|err| AppError::msg(format!("failed to run {}: {err}", netns.display())))?;
        return Ok(exit_code_from_status(status));
    }

    let crate_dir = fs::canonicalize(Path::new(&args[0])).map_err(|err| {
        AppError::msg(format!(
            "failed to resolve crate dir {}: {err}",
            Path::new(&args[0]).display()
        ))
    })?;
    let cargo_args = &args[1..];
    let home = home_dir()?;
    let toolchain = env_var_non_empty("PG_LAB_TOOLCHAIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".rustup/toolchains/1.97.1-x86_64-unknown-linux-gnu/bin"));
    let cargo_bin = toolchain.join("cargo");
    let rustc_bin = toolchain.join("rustc");
    let rustdoc_bin = toolchain.join("rustdoc");
    if !is_executable(&cargo_bin) || !is_executable(&rustc_bin) {
        eprintln!("toolchain not found: {}", toolchain.display());
        return Err(AppError::Exit(2));
    }

    let port: u16 = 55432;
    let work = TempDirGuard::create(&tmp_base(), "pg-lab-test-")?;
    let sock = work.path().join("sock");
    let data = work.path().join("data");
    fs::create_dir_all(&sock)
        .map_err(|err| AppError::msg(format!("failed to create {}: {err}", sock.display())))?;

    let _pg_guard = PgStopGuard {
        data_dir: data.clone(),
        mode: "immediate",
        wait: false,
    };

    let initdb_log = work.path().join("initdb.log");
    let initdb_ok = run_logged(
        Command::new("initdb").arg("-D").arg(&data).args([
            "-U",
            "factory",
            "--auth=trust",
            "-E",
            "UTF8",
        ]),
        &initdb_log,
    )?;
    if !initdb_ok {
        eprintln!("initdb failed:");
        if let Ok(text) = fs::read_to_string(&initdb_log) {
            eprintln!("{}", tail_lines(&text, 20));
        }
        return Err(AppError::Exit(1));
    }

    let pg_log = work.path().join("pg.log");
    let start_log = work.path().join("start.log");
    let opts = format!(
        "-k {} -c listen_addresses='' -c port={port}",
        sock.display()
    );
    let start_ok = run_logged(
        Command::new("pg_ctl")
            .arg("-D")
            .arg(&data)
            .arg("-l")
            .arg(&pg_log)
            .arg("-w")
            .arg("-o")
            .arg(&opts)
            .arg("start"),
        &start_log,
    )?;
    if !start_ok {
        eprintln!("private Postgres failed to start:");
        if let Ok(text) = fs::read_to_string(&start_log) {
            eprint!("{text}");
        }
        if let Ok(text) = fs::read_to_string(&pg_log) {
            eprintln!("{}", tail_lines(&text, 20));
        }
        return Err(AppError::Exit(1));
    }

    let old_path = env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{old_path}", toolchain.display());
    let offline = env_var_non_empty("CARGO_NET_OFFLINE").unwrap_or_else(|| "true".to_owned());
    let timeout = env_var_non_empty("PG_LAB_TIMEOUT").unwrap_or_else(|| "240".to_owned());
    let test_url = format!(
        "postgres://factory@localhost:{port}/postgres?host={}",
        sock.display()
    );

    let status = Command::new("timeout")
        .arg(&timeout)
        .arg(&cargo_bin)
        .arg("test")
        .args(cargo_args)
        .current_dir(&crate_dir)
        .env("PATH", new_path)
        .env("CARGO_BUILD_RUSTC", &rustc_bin)
        .env("CARGO_BUILD_RUSTDOC", &rustdoc_bin)
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        .env("CARGO_NET_OFFLINE", offline)
        .env("SCARLETT_PG_TEST_URL", test_url)
        .status()
        .map_err(|err| AppError::msg(format!("failed to run timeout/cargo test: {err}")))?;

    Ok(exit_code_from_status(status))
}

fn find_repo_path(rel: &str) -> Option<PathBuf> {
    if let Ok(cwd) = env::current_dir() {
        for ancestor in cwd.ancestors() {
            let candidate = ancestor.join(rel);
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    if let Ok(exe) = env::current_exe() {
        for ancestor in exe.ancestors() {
            let candidate = ancestor.join(rel);
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    None
}

fn rustup_which(tool: &str) -> Result<String, AppError> {
    let output = Command::new("rustup")
        .args(["which", tool])
        .output()
        .map_err(|err| AppError::msg(format!("failed to run rustup which {tool}: {err}")))?;
    if !output.status.success() {
        return Err(AppError::msg(format!(
            "rustup which {tool} failed with status {}",
            exit_code_from_status(output.status)
        )));
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if path.is_empty() {
        return Err(AppError::msg(format!(
            "rustup which {tool} returned empty path"
        )));
    }
    Ok(path)
}

fn cmd_turn_pg_lab(args: &[OsString]) -> Result<u8, AppError> {
    if args.first().and_then(|s| s.to_str()) == Some("--inner") {
        return cmd_turn_pg_lab_inner();
    }

    let mut crate_override: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_string_lossy().as_ref() {
            "--crate" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("--crate requires a path argument");
                    return Err(AppError::Exit(2));
                };
                crate_override = Some(PathBuf::from(val));
                i += 2;
            }
            other => {
                eprintln!("unknown argument for turn-pg-lab: {other}");
                return Err(AppError::Exit(2));
            }
        }
    }

    let crate_dir = match crate_override {
        Some(path) => path,
        None => match env_var_non_empty("CRATE") {
            Some(path) => PathBuf::from(path),
            None => find_repo_path("crates/scarlett-runtime/Cargo.toml")
                .ok_or_else(|| {
                    AppError::msg("could not locate crates/scarlett-runtime; pass --crate <CRATE_DIR>")
                })?,
        },
    };
    let crate_dir = fs::canonicalize(&crate_dir).map_err(|err| {
        AppError::msg(format!(
            "failed to resolve crate dir {}: {err}",
            crate_dir.display()
        ))
    })?;

    let cargo_bin = rustup_which("cargo")?;
    let rustc_bin = rustup_which("rustc")?;
    let home = home_dir()?;
    let cargo_home = env_var_non_empty("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cargo"));
    let rustup_home = env_var_non_empty("RUSTUP_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".rustup"));
    let path_env = env::var("PATH").unwrap_or_default();
    let self_exe = env::current_exe()
        .map_err(|err| AppError::msg(format!("failed to resolve current executable: {err}")))?;

    let lab = TempDirGuard::create(&tmp_base(), "pg.")?;
    let pgdata = lab.path().join("pgdata");
    let init_status = Command::new("initdb")
        .arg("-D")
        .arg(&pgdata)
        .args(["--auth=trust", "--username=factory"])
        .stdout(Stdio::null())
        .status()
        .map_err(|err| AppError::msg(format!("failed to run initdb: {err}")))?;
    if !init_status.success() {
        return Ok(exit_code_from_status(init_status));
    }

    let status = Command::new("bwrap")
        .args([
            "--unshare-net",
            "--unshare-pid",
            "--die-with-parent",
            "--clearenv",
            "--ro-bind",
            "/",
            "/",
            "--tmpfs",
            "/run",
            "--tmpfs",
            "/tmp",
            "--bind",
        ])
        .arg(lab.path())
        .arg(lab.path())
        .args(["--proc", "/proc", "--dev", "/dev"])
        .args(["--setenv", "PATH", &path_env])
        .arg("--setenv")
        .arg("HOME")
        .arg(lab.path().join("home"))
        .arg("--setenv")
        .arg("RUSTUP_HOME")
        .arg(&rustup_home)
        .arg("--setenv")
        .arg("CARGO_HOME")
        .arg(&cargo_home)
        .arg("--setenv")
        .arg("CARGO_TARGET_DIR")
        .arg(lab.path().join("target"))
        .arg("--setenv")
        .arg("LAB")
        .arg(lab.path())
        .args(["--setenv", "CARGO", &cargo_bin])
        .arg("--setenv")
        .arg("CRATE")
        .arg(&crate_dir)
        .args(["--setenv", "RUSTC_SCOPED_INNER", ""])
        .args(["--setenv", "RUSTC", &rustc_bin])
        .arg(&self_exe)
        .args(["turn-pg-lab", "--inner"])
        .status()
        .map_err(|err| AppError::msg(format!("failed to run bwrap: {err}")))?;

    Ok(exit_code_from_status(status))
}

fn cmd_turn_pg_lab_inner() -> Result<u8, AppError> {
    let lab = PathBuf::from(
        env_var_non_empty("LAB")
            .ok_or_else(|| AppError::msg("LAB environment variable missing"))?,
    );
    let cargo_bin = env_var_non_empty("CARGO")
        .ok_or_else(|| AppError::msg("CARGO environment variable missing"))?;
    let crate_dir = PathBuf::from(
        env_var_non_empty("CRATE")
            .ok_or_else(|| AppError::msg("CRATE environment variable missing"))?,
    );

    let pgsock = lab.join("pgsock");
    let pgdata = lab.join("pgdata");
    for dir in [&pgsock, &lab.join("home"), &lab.join("target")] {
        fs::create_dir_all(dir)
            .map_err(|err| AppError::msg(format!("failed to create {}: {err}", dir.display())))?;
    }

    let _pg_guard = PgStopGuard {
        data_dir: pgdata.clone(),
        mode: "fast",
        wait: true,
    };

    let opts = format!("-h 127.0.0.1 -p 54339 -k {}", pgsock.display());
    let start_status = Command::new("pg_ctl")
        .arg("-D")
        .arg(&pgdata)
        .args(["-w", "-t", "30", "-o", &opts, "-l"])
        .arg(lab.join("pg.log"))
        .arg("start")
        .stdout(Stdio::null())
        .status()
        .map_err(|err| AppError::msg(format!("failed to run pg_ctl start: {err}")))?;
    if !start_status.success() {
        return Ok(exit_code_from_status(start_status));
    }

    let repo = find_repo_path("Cargo.toml")
        .and_then(|manifest| manifest.parent().map(Path::to_path_buf))
        .ok_or_else(|| AppError::msg("could not locate workspace Cargo.toml"))?;
    let status = Command::new(&cargo_bin)
        .args(["test", "--locked", "--offline", "--manifest-path"])
        .arg(repo.join("Cargo.toml"))
        .args([
            "--package",
            "scarlett-runtime",
            "--test",
            "turn_pg_turn_storage",
            "scoped_turn_",
            "--",
            "--ignored",
        ])
        .env(
            "SCARLETT_PG_TEST_URL",
            "postgres://factory@127.0.0.1:54339/postgres",
        )
        .status()
        .map_err(|err| AppError::msg(format!("failed to run cargo test: {err}")))?;

    Ok(exit_code_from_status(status))
}

fn format_embed_pg_conf(sock_dir: &Path, pgvector_prefix: &Path) -> String {
    format!(
        "listen_addresses = '127.0.0.1'\n\
port = 54339\n\
unix_socket_directories = '{}'\n\
extension_control_path = '$system:{}/usr/share/postgresql'\n\
dynamic_library_path = '$libdir:{}/usr/lib/postgresql'\n",
        sock_dir.display(),
        pgvector_prefix.display(),
        pgvector_prefix.display(),
    )
}

fn cmd_embed_pg_lab(args: &[OsString]) -> Result<u8, AppError> {
    if args.first().and_then(|s| s.to_str()) == Some("--inner") {
        let mut inner_args = &args[1..];
        if inner_args.first().and_then(|s| s.to_str()) == Some("--") {
            inner_args = &inner_args[1..];
        }
        return cmd_embed_pg_lab_inner(inner_args);
    }

    if args.is_empty() {
        eprintln!("Usage: lab-runner embed-pg-lab <COMMAND> [args...]");
        return Err(AppError::Exit(2));
    }

    let raw_prefix = env_var_non_empty("PGVECTOR_PREFIX")
        .ok_or_else(|| AppError::msg("set PGVECTOR_PREFIX to the pgvector DESTDIR"))?;
    let prefix = fs::canonicalize(&raw_prefix).map_err(|err| {
        AppError::msg(format!(
            "failed to resolve PGVECTOR_PREFIX {raw_prefix}: {err}"
        ))
    })?;
    let control = prefix.join("usr/share/postgresql/extension/vector.control");
    if !control.is_file() {
        eprintln!("no vector.control under {}", prefix.display());
        return Err(AppError::Exit(1));
    }

    let home = home_dir()?;
    let run_dir = TempDirGuard::create(&home.join(".cache/tmp"), "pglab.")?;
    let run_home = run_dir.path().join("home");
    fs::create_dir_all(&run_home)
        .map_err(|err| AppError::msg(format!("failed to create {}: {err}", run_home.display())))?;
    let target_dir = env_var_non_empty("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| run_dir.path().join("target"));
    fs::create_dir_all(&target_dir).map_err(|err| {
        AppError::msg(format!("failed to create {}: {err}", target_dir.display()))
    })?;

    let path_env = env::var("PATH").unwrap_or_default();
    let self_exe = env::current_exe()
        .map_err(|err| AppError::msg(format!("failed to resolve current executable: {err}")))?;

    let status = Command::new("bwrap")
        .args(["--unshare-net", "--die-with-parent", "--ro-bind", "/", "/"])
        .arg("--bind")
        .arg(run_dir.path())
        .arg(run_dir.path())
        .arg("--bind")
        .arg(&target_dir)
        .arg(&target_dir)
        .args(["--bind", "/cache/cargo-shared", "/cache/cargo-shared"])
        .arg("--bind")
        .arg(home.join(".rustup"))
        .arg(home.join(".rustup"))
        .args(["--proc", "/proc", "--dev", "/dev"])
        .arg("--setenv")
        .arg("PG_RUN")
        .arg(run_dir.path())
        .arg("--setenv")
        .arg("PGVECTOR_PREFIX")
        .arg(&prefix)
        .arg("--setenv")
        .arg("HOME")
        .arg(&home)
        .arg("--setenv")
        .arg("TMPDIR")
        .arg(&run_home)
        .args(["--setenv", "CARGO_HOME", "/cache/cargo-shared"])
        .arg("--setenv")
        .arg("CARGO_TARGET_DIR")
        .arg(&target_dir)
        .args(["--setenv", "RUSTC_WRAPPER", ""])
        .args(["--setenv", "CARGO_NET_OFFLINE", "true"])
        .args(["--setenv", "PATH", &path_env])
        .arg(&self_exe)
        .args(["embed-pg-lab", "--inner", "--"])
        .args(args)
        .status()
        .map_err(|err| AppError::msg(format!("failed to run bwrap: {err}")))?;

    Ok(exit_code_from_status(status))
}

fn cmd_embed_pg_lab_inner(cmd_args: &[OsString]) -> Result<u8, AppError> {
    let Some((program, rest)) = cmd_args.split_first() else {
        eprintln!("embed-pg-lab requires a command to execute");
        return Err(AppError::Exit(2));
    };
    let pg_run = PathBuf::from(
        env_var_non_empty("PG_RUN")
            .ok_or_else(|| AppError::msg("PG_RUN environment variable missing"))?,
    );
    let prefix = PathBuf::from(
        env_var_non_empty("PGVECTOR_PREFIX")
            .ok_or_else(|| AppError::msg("PGVECTOR_PREFIX environment variable missing"))?,
    );

    let pg_data = pg_run.join("pg");
    let sock_dir = pg_run.join("sock");
    let init_status = Command::new("initdb")
        .arg("-D")
        .arg(&pg_data)
        .args([
            "--auth=trust",
            "--username=factory",
            "--no-locale",
            "--encoding=UTF8",
        ])
        .stdout(Stdio::null())
        .status()
        .map_err(|err| AppError::msg(format!("failed to run initdb: {err}")))?;
    if !init_status.success() {
        return Ok(exit_code_from_status(init_status));
    }

    fs::create_dir_all(&sock_dir)
        .map_err(|err| AppError::msg(format!("failed to create {}: {err}", sock_dir.display())))?;

    let conf_path = pg_data.join("postgresql.conf");
    let conf_extra = format_embed_pg_conf(&sock_dir, &prefix);
    let mut conf_file = OpenOptions::new()
        .append(true)
        .open(&conf_path)
        .map_err(|err| AppError::msg(format!("failed to open {}: {err}", conf_path.display())))?;
    conf_file
        .write_all(conf_extra.as_bytes())
        .map_err(|err| AppError::msg(format!("failed to write {}: {err}", conf_path.display())))?;

    let _pg_guard = PgStopGuard {
        data_dir: pg_data.clone(),
        mode: "fast",
        wait: true,
    };

    let start_status = Command::new("pg_ctl")
        .arg("-D")
        .arg(&pg_data)
        .args(["-w", "-t", "30", "-l"])
        .arg(pg_run.join("pg.log"))
        .arg("start")
        .stdout(Stdio::null())
        .status()
        .map_err(|err| AppError::msg(format!("failed to run pg_ctl start: {err}")))?;
    if !start_status.success() {
        return Ok(exit_code_from_status(start_status));
    }

    let createdb_status = Command::new("createdb")
        .args([
            "-h",
            "127.0.0.1",
            "-p",
            "54339",
            "-U",
            "factory",
            "scarlett_pg_workflow_test",
        ])
        .status()
        .map_err(|err| AppError::msg(format!("failed to run createdb: {err}")))?;
    if !createdb_status.success() {
        return Ok(exit_code_from_status(createdb_status));
    }

    let pg_url = "postgres://factory:factory@127.0.0.1:54339/scarlett_pg_workflow_test";
    let status = Command::new(program)
        .args(rest)
        .env("PG_URL", pg_url)
        .env("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB", "yes")
        .env("SCARLETT_PG_WORKFLOW_TEST_URL", pg_url)
        .status()
        .map_err(|err| {
            AppError::msg(format!(
                "failed to run {}: {err}",
                program.to_string_lossy()
            ))
        })?;

    Ok(exit_code_from_status(status))
}

const COLLATION_SOURCES: &[(&str, &str)] = &[
    (
        "https://github.com/unicode-org/cldr-json/releases/download/48.0.0/cldr-48.0.0-json-full.zip",
        "cldr-48.0.0-json-full.zip",
    ),
    (
        "https://github.com/unicode-org/icu/releases/download/release-78.2/icu4x-icuexportdata-78.2.zip",
        "icu4x-icuexportdata-78.2.zip",
    ),
    (
        "https://www.unicode.org/Public/17.0.0/ucd/UCD.zip",
        "ucd/UCD.zip",
    ),
    (
        "https://www.unicode.org/Public/17.0.0/ucd/Unihan.zip",
        "ucd/Unihan.zip",
    ),
];

fn cmd_collation_fetch(args: &[OsString]) -> Result<u8, AppError> {
    let mut root: Option<PathBuf> = None;
    let mut checksums_path: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_string_lossy().as_ref() {
            "--checksums" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("--checksums requires a path argument");
                    return Err(AppError::Exit(2));
                };
                checksums_path = Some(PathBuf::from(val));
                i += 2;
            }
            _ if root.is_none() => {
                root = Some(PathBuf::from(&args[i]));
                i += 1;
            }
            other => {
                eprintln!("unexpected argument for collation-fetch: {other}");
                return Err(AppError::Exit(2));
            }
        }
    }

    let Some(root) = root else {
        eprintln!("Usage: lab-runner collation-fetch <input-root> [--checksums <path>]");
        return Err(AppError::Exit(2));
    };

    let checksums = match checksums_path {
        Some(path) => path,
        None => find_repo_path("rust/tools/collation-datagen/checksums.sha256")
            .or_else(|| {
                let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../collation-datagen/checksums.sha256");
                manifest.is_file().then_some(manifest)
            })
            .ok_or_else(|| {
                AppError::msg(
                    "could not locate rust/tools/collation-datagen/checksums.sha256; pass --checksums <path>",
                )
            })?,
    };

    fs::create_dir_all(root.join("ucd")).map_err(|err| {
        AppError::msg(format!(
            "failed to create {}: {err}",
            root.join("ucd").display()
        ))
    })?;

    for (url, dest) in COLLATION_SOURCES {
        let dest_path = root.join(dest);
        download_to_file(url, &dest_path)?;
    }

    verify_sha256_manifest(&checksums, &root)?;

    for archive in ["ucd/UCD.zip", "ucd/Unihan.zip"] {
        let status = Command::new("unzip")
            .args(["-q", "-o", archive, "-d", "ucd"])
            .current_dir(&root)
            .status()
            .map_err(|err| AppError::msg(format!("failed to run unzip on {archive}: {err}")))?;
        if !status.success() {
            return Ok(exit_code_from_status(status));
        }
    }

    println!("inputs ready in {}", root.display());
    Ok(0)
}

fn download_to_file(url: &str, dest_path: &Path) -> Result<(), AppError> {
    let mut last_err = String::new();
    for attempt in 1..=3u8 {
        match ureq::get(url).call() {
            Ok(response) => {
                let mut reader = response.into_body().into_reader();
                let mut out = File::create(dest_path).map_err(|err| {
                    AppError::msg(format!("failed to create {}: {err}", dest_path.display()))
                })?;
                io::copy(&mut reader, &mut out).map_err(|err| {
                    AppError::msg(format!(
                        "failed to write {} from {url}: {err}",
                        dest_path.display()
                    ))
                })?;
                out.flush().map_err(|err| {
                    AppError::msg(format!("failed to flush {}: {err}", dest_path.display()))
                })?;
                return Ok(());
            }
            Err(err) => {
                last_err = format!("attempt {attempt}/3 failed for {url}: {err}");
            }
        }
    }
    Err(AppError::msg(format!(
        "failed to download {url}: {last_err}"
    )))
}

fn verify_sha256_manifest(manifest_path: &Path, base_dir: &Path) -> Result<(), AppError> {
    let contents = fs::read_to_string(manifest_path).map_err(|err| {
        AppError::msg(format!(
            "failed to read checksum manifest {}: {err}",
            manifest_path.display()
        ))
    })?;
    let mut mismatches = 0usize;
    for (idx, raw_line) in contents.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((expected, rest)) = line.split_once(char::is_whitespace) else {
            return Err(AppError::msg(format!(
                "invalid checksum entry at {}:{}",
                manifest_path.display(),
                idx + 1
            )));
        };
        let rel_path = rest.trim_start().trim_start_matches('*');
        let target = base_dir.join(rel_path);
        let actual = sha256_file(&target)?;
        if actual.eq_ignore_ascii_case(expected) {
            println!("{rel_path}: OK");
        } else {
            eprintln!("{rel_path}: FAILED (expected {expected}, got {actual})");
            mismatches += 1;
        }
    }
    if mismatches > 0 {
        return Err(AppError::msg(format!(
            "checksum verification failed: {mismatches} file(s) did not match"
        )));
    }
    Ok(())
}

struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_bits: u64,
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buffer: [0u8; 64],
            buffer_len: 0,
            total_bits: 0,
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (word, chunk) in w.iter_mut().zip(block.chunks_exact(4)) {
            if let [b0, b1, b2, b3] = *chunk {
                *word = u32::from_be_bytes([b0, b1, b2, b3]);
            }
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bits = self.total_bits.wrapping_add((data.len() as u64) * 8);
        if self.buffer_len > 0 {
            let need = 64 - self.buffer_len;
            if data.len() < need {
                self.buffer[self.buffer_len..self.buffer_len + data.len()].copy_from_slice(data);
                self.buffer_len += data.len();
                return;
            }
            self.buffer[self.buffer_len..64].copy_from_slice(&data[..need]);
            let block = self.buffer;
            self.compress(&block);
            self.buffer_len = 0;
            data = &data[need..];
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffer_len = data.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let total_bits = self.total_bits;
        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;
        if self.buffer_len > 56 {
            for b in &mut self.buffer[self.buffer_len..64] {
                *b = 0;
            }
            let block = self.buffer;
            self.compress(&block);
            self.buffer_len = 0;
        }
        for b in &mut self.buffer[self.buffer_len..56] {
            *b = 0;
        }
        self.buffer[56..64].copy_from_slice(&total_bits.to_be_bytes());
        let block = self.buffer;
        self.compress(&block);

        let mut hex = String::with_capacity(64);
        for word in self.state {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{word:08x}");
        }
        hex
    }
}

fn sha256_file(path: &Path) -> Result<String, AppError> {
    let mut file = File::open(path)
        .map_err(|err| AppError::msg(format!("failed to open {}: {err}", path.display())))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 16384];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|err| AppError::msg(format!("failed to read {}: {err}", path.display())))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

const FUZZ_CORPUS_JS: &str = r#"let s = 0x9e3779b9;
const rnd = () => { s ^= s << 13; s >>>= 0; s ^= s >>> 17; s ^= s << 5; s >>>= 0; return s / 4294967296; };
const pick = a => a[Math.floor(rnd() * a.length)];
const pools = {
  han: () => String.fromCodePoint(0x4e00 + Math.floor(rnd() * 20900)),
  extb: () => String.fromCodePoint(0x20000 + Math.floor(rnd() * 4000)),
  mark: () => String.fromCodePoint(0x300 + Math.floor(rnd() * 112)),
  latin: () => pick(['a', 'A', 'b', 'B', 'z', 'Z', 'é', 'É', 'e', 'ö', 'ß', 'ñ', '0', '9', '-', ' ', 'a\u0301']),
  kana: () => String.fromCodePoint(0x3041 + Math.floor(rnd() * 86)),
  hangul: () => String.fromCodePoint(0xac00 + Math.floor(rnd() * 11172)),
  emoji: () => pick(['😀', '🇦', '🇧', '❤', '©']),
  fw: () => String.fromCodePoint(0xff01 + Math.floor(rnd() * 94)),
};
const cats = {
  mixed: ['han', 'extb', 'mark', 'latin', 'kana', 'hangul', 'emoji', 'fw'],
  han: ['han'], extb_vs_bmp: ['extb', 'han'], mark: ['mark', 'latin'], marks_only: ['mark'],
};
const plan = [['mixed', 150000], ['han', 40000], ['extb_vs_bmp', 30000], ['mark', 20000], ['marks_only', 10000], ['mixed', 50000]];
const gen = c => { const n = 1 + Math.floor(rnd() * 4); let o = ''; for (let i = 0; i < n; i++) o += pools[pick(cats[c])](); return o; };
const lines = [];
for (const [c, n] of plan) for (let i = 0; i < n; i++) {
  const a = gen(c); let b = gen(c);
  if ((c === 'mark' || c === 'marks_only') && rnd() < 0.5) b = a.slice(0, 1) + pools.mark();
  const cls = c === 'han' ? 'han' : c === 'extb_vs_bmp' ? 'extb' : c;
  lines.push([a, b, Math.sign(a.localeCompare(b)), cls].join('\t'));
}
require('fs').writeFileSync(process.env.OUT, lines.join('\n') + '\n');
console.log(lines.length);
"#;

fn cmd_collation_fuzz(args: &[OsString]) -> Result<u8, AppError> {
    let Some(out_path) = args.first() else {
        eprintln!("Usage: lab-runner collation-fuzz <out.tsv> [node]");
        return Err(AppError::Exit(2));
    };
    let node_bin = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| OsString::from("node"));

    let mut child = Command::new(&node_bin)
        .arg("-")
        .env("OUT", out_path)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|err| {
            AppError::msg(format!(
                "failed to spawn {}: {err}",
                node_bin.to_string_lossy()
            ))
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(FUZZ_CORPUS_JS.as_bytes())
            .map_err(|err| AppError::msg(format!("failed to write script to node stdin: {err}")))?;
    }

    let status = child
        .wait()
        .map_err(|err| AppError::msg(format!("failed to wait on node: {err}")))?;
    Ok(exit_code_from_status(status))
}

fn cmd_collation_verify(args: &[OsString]) -> Result<u8, AppError> {
    if args.len() < 2 {
        eprintln!("Usage: lab-runner collation-verify <blob> <corpus>");
        return Err(AppError::Exit(2));
    }
    let bin =
        env_var_non_empty("COLLATION_DATAGEN").unwrap_or_else(|| "collation-datagen".to_owned());
    let status = Command::new(&bin)
        .arg("compare")
        .arg(&args[0])
        .arg(&args[1])
        .status()
        .map_err(|err| AppError::msg(format!("failed to run {bin}: {err}")))?;
    Ok(exit_code_from_status(status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vectors() {
        let mut empty = Sha256::new();
        empty.update(b"");
        assert_eq!(
            empty.finalize_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        let mut abc = Sha256::new();
        abc.update(b"abc");
        assert_eq!(
            abc.finalize_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        let mut long = Sha256::new();
        long.update(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
        assert_eq!(
            long.finalize_hex(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn verify_manifest_succeeds_and_detects_mismatch() -> Result<(), String> {
        let dir = TempDirGuard::create(&tmp_base(), "lab-runner-test-")?;
        fs::write(dir.path().join("a.txt"), b"abc").map_err(|err| err.to_string())?;
        let manifest = dir.path().join("checksums.sha256");
        fs::write(
            &manifest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  a.txt\n",
        )
        .map_err(|err| err.to_string())?;
        assert!(verify_sha256_manifest(&manifest, dir.path()).is_ok());

        fs::write(
            &manifest,
            "0000000000000000000000000000000000000000000000000000000000000000  a.txt\n",
        )
        .map_err(|err| err.to_string())?;
        assert!(verify_sha256_manifest(&manifest, dir.path()).is_err());
        Ok(())
    }

    #[test]
    fn embed_pg_conf_preserves_dollar_tokens() {
        let conf = format_embed_pg_conf(Path::new("/run/sock"), Path::new("/opt/pgvec"));
        assert!(
            conf.contains("extension_control_path = '$system:/opt/pgvec/usr/share/postgresql'")
        );
        assert!(conf.contains("dynamic_library_path = '$libdir:/opt/pgvec/usr/lib/postgresql'"));
        assert!(conf.contains("unix_socket_directories = '/run/sock'"));
    }

    #[test]
    fn tail_lines_returns_last_n_lines() {
        assert_eq!(tail_lines("a\nb\nc\nd", 2), "c\nd");
        assert_eq!(tail_lines("a\nb", 10), "a\nb");
    }

    #[test]
    fn download_to_file_fetches_loopback_http() -> Result<(), String> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 512];
                let _ = stream.read(&mut req_buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\nhello-world",
                );
            }
        });
        let dir = TempDirGuard::create(&tmp_base(), "lab-runner-dl-")?;
        let dest = dir.path().join("payload.bin");
        let url = format!("http:\x2f\x2f127.0.0.1:{port}/payload.bin");
        download_to_file(&url, &dest).map_err(|err| match err {
            AppError::Message(m) => m,
            AppError::Exit(c) => format!("exit {c}"),
        })?;
        let _ = server.join();
        let got = fs::read(&dest).map_err(|e| e.to_string())?;
        assert_eq!(got, b"hello-world");
        Ok(())
    }
}
