use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::Write;
use std::net::TcpStream;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_ENCRYPTION_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
pub const DEFAULT_STATE_SECRET: &str = "oracle-local-only";
pub const DEFAULT_PG_PORT: u16 = 54339;
pub const DEFAULT_HTTP_PORT: u16 = 4127;
pub const DEFAULT_DB_NAME: &str = "scarlett_rust_parity";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub struct TempDir {
    path: PathBuf,
    keep: bool,
}

impl TempDir {
    pub fn new(prefix: &str) -> Result<Self, String> {
        let base = env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(env::temp_dir);
        Self::new_in(&base, prefix)
    }

    pub fn new_in(base: &Path, prefix: &str) -> Result<Self, String> {
        fs::create_dir_all(base)
            .map_err(|e| format!("failed to create temp parent {}: {e}", base.display()))?;
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for _ in 0..64 {
            let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = base.join(format!("{prefix}.{pid}.{nanos}.{seq}"));
            match fs::create_dir(&candidate) {
                Ok(()) => {
                    return Ok(Self {
                        path: candidate,
                        keep: false,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(format!(
                        "failed to create temp dir {}: {e}",
                        candidate.display()
                    ));
                }
            }
        }
        Err(format!(
            "failed to allocate temp dir under {}",
            base.display()
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn set_keep(&mut self, keep: bool) {
        self.keep = keep;
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

pub fn parse_loopback_only(proc_net_dev: &str) -> bool {
    let mut found_lo = false;
    for line in proc_net_dev.lines() {
        let Some((iface, _)) = line.split_once(':') else {
            continue;
        };
        if iface.contains('|') {
            continue;
        }
        let name = iface.trim();
        if name == "lo" {
            found_lo = true;
        } else {
            return false;
        }
    }
    found_lo
}

pub fn ensure_loopback_only(context: &str) -> Result<(), String> {
    let content = fs::read_to_string("/proc/net/dev")
        .map_err(|e| format!("failed to read /proc/net/dev: {e}"))?;
    if !parse_loopback_only(&content) {
        return Err(format!(
            "{context} must run in a network namespace with only loopback."
        ));
    }
    Ok(())
}

pub fn check_disposable_db(
    disposable_flag: Option<&str>,
    database_url: Option<&str>,
    expected_url: &str,
) -> Result<(), String> {
    if disposable_flag != Some("yes") || database_url != Some(expected_url) {
        return Err(format!(
            "Refusing: SCARLETT_PARITY_DISPOSABLE_DB=yes and DATABASE_URL={expected_url} are required."
        ));
    }
    Ok(())
}

pub fn ensure_disposable_db(expected_url: &str) -> Result<(), String> {
    let flag = env::var("SCARLETT_PARITY_DISPOSABLE_DB").ok();
    let url = env::var("DATABASE_URL").ok();
    check_disposable_db(flag.as_deref(), url.as_deref(), expected_url)
}

pub fn ensure_no_runtime_env_files(dir: &Path) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed to read dir entry: {e}"))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with(".env") && name_str != ".env.example" {
            return Err(format!(
                "Refusing runtime env file: {}",
                entry.path().display()
            ));
        }
    }
    Ok(())
}

pub fn require_tool(tool: &str) -> Result<(), String> {
    let path_var = env::var_os("PATH").unwrap_or_default();
    for dir in env::split_paths(&path_var) {
        let full = dir.join(tool);
        if full.is_file() {
            return Ok(());
        }
    }
    Err(format!("Missing required tool: {tool}"))
}

pub fn repo_root() -> Result<PathBuf, String> {
    if let Ok(root) = env::var("SCARLETT_REPO_ROOT") {
        return Ok(PathBuf::from(root));
    }
    let cwd = env::current_dir().map_err(|e| format!("failed to get cwd: {e}"))?;
    for ancestor in cwd.ancestors() {
        if ancestor.join("rust/parity").is_dir() && ancestor.join("Cargo.toml").is_file() {
            return Ok(ancestor.to_path_buf());
        }
        if ancestor.join("crates/scarlett-server/Cargo.toml").is_file() {
            return Ok(ancestor.to_path_buf());
        }
    }
    let exe = env::current_exe().map_err(|e| format!("failed to get current exe: {e}"))?;
    for ancestor in exe.ancestors() {
        if ancestor.join("rust/parity").is_dir() && ancestor.join("Cargo.toml").is_file() {
            return Ok(ancestor.to_path_buf());
        }
        if ancestor.join("crates/scarlett-server/Cargo.toml").is_file() {
            return Ok(ancestor.to_path_buf());
        }
    }
    Err(format!(
        "cannot locate repository root from cwd {} or executable {}",
        cwd.display(),
        exe.display()
    ))
}

pub fn parity_root() -> Result<PathBuf, String> {
    if let Ok(root) = env::var("PARITY_ROOT") {
        return Ok(PathBuf::from(root));
    }
    Ok(repo_root()?.join("rust/parity"))
}

pub fn env_u16(key: &str, default: u16) -> Result<u16, String> {
    match env::var(key) {
        Ok(val) if !val.trim().is_empty() => val
            .trim()
            .parse::<u16>()
            .map_err(|e| format!("invalid port in {key}={val}: {e}")),
        _ => Ok(default),
    }
}

pub fn env_u64(key: &str, default: u64) -> Result<u64, String> {
    match env::var(key) {
        Ok(val) if !val.trim().is_empty() => val
            .trim()
            .parse::<u64>()
            .map_err(|e| format!("invalid integer in {key}={val}: {e}")),
        _ => Ok(default),
    }
}

pub fn db_name() -> String {
    env::var("SCARLETT_PARITY_DB")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_DB_NAME.to_string())
}

pub fn is_port_in_use(port: u16) -> bool {
    TcpStream::connect(("127.0.0.1", port)).is_ok()
}

pub fn copy_app_tree(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("failed to create {}: {e}", dst.display()))?;
    let excludes = [
        "node_modules",
        ".scarlett",
        ".git",
        ".beads",
        "tmp",
        ".cargo",
        "target",
        ".jj",
        ".direnv",
        ".worktrees",
        "__pycache__",
        ".pytest_cache",
        ".DS_Store",
    ];
    copy_dir_filtered(src, dst, &excludes)?;
    let nm = src.join("node_modules");
    if nm.exists() {
        symlink(&nm, dst.join("node_modules"))
            .map_err(|e| format!("failed to symlink node_modules: {e}"))?;
    }
    Ok(())
}

fn copy_dir_filtered(src: &Path, dst: &Path, excludes: &[&str]) -> Result<(), String> {
    let entries = fs::read_dir(src).map_err(|e| format!("read_dir {}: {e}", src.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("dir entry error: {e}"))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if excludes.iter().any(|ex| *ex == name_str) {
            continue;
        }
        if name_str.ends_with(".log")
            || (name_str.starts_with(".env") && name_str != ".env.example")
        {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let meta = fs::symlink_metadata(&src_path)
            .map_err(|e| format!("metadata {}: {e}", src_path.display()))?;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&src_path)
                .map_err(|e| format!("read_link {}: {e}", src_path.display()))?;
            symlink(&target, &dst_path)
                .map_err(|e| format!("symlink {}: {e}", dst_path.display()))?;
        } else if meta.is_dir() {
            fs::create_dir_all(&dst_path)
                .map_err(|e| format!("create_dir {}: {e}", dst_path.display()))?;
            copy_dir_filtered(&src_path, &dst_path, excludes)?;
        } else if meta.is_file() {
            fs::copy(&src_path, &dst_path).map_err(|e| {
                format!("copy {} -> {}: {e}", src_path.display(), dst_path.display())
            })?;
        }
    }
    Ok(())
}

pub struct ManagedProcess {
    child: Child,
    log_path: PathBuf,
}

impl ManagedProcess {
    pub fn spawn_clean(
        program: &str,
        args: &[&str],
        envs: &[(&str, &str)],
        cwd: Option<&Path>,
        log_path: &Path,
    ) -> Result<Self, String> {
        let log_file = fs::File::create(log_path)
            .map_err(|e| format!("failed to create log {}: {e}", log_path.display()))?;
        let err_file = log_file
            .try_clone()
            .map_err(|e| format!("failed to clone log handle: {e}"))?;
        let mut cmd = Command::new("setsid");
        cmd.arg(program);
        cmd.args(args);
        cmd.env_clear();
        for (k, v) in envs {
            cmd.env(k, v);
        }
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::from(log_file));
        cmd.stderr(Stdio::from(err_file));
        let child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn {program} via setsid: {e}"))?;
        Ok(Self {
            child,
            log_path: log_path.to_path_buf(),
        })
    }

    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub fn read_log(&self) -> String {
        fs::read_to_string(&self.log_path).unwrap_or_default()
    }

    pub fn stop(&mut self) {
        let pgid = format!("-{}", self.child.id());
        let _ = Command::new("kill")
            .args(["-TERM", "--", &pgid])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = Command::new("kill")
            .args(["-KILL", "--", &pgid])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = self.child.wait();
    }
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn wait_health_ready(
    port: u16,
    proc_handle: &mut ManagedProcess,
    timeout_secs: u64,
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    while Instant::now() < deadline {
        if crate::http::http_get_ok("127.0.0.1", port, "/health", Duration::from_secs(1)) {
            return Ok(());
        }
        if !proc_handle.is_running() {
            let log = proc_handle.read_log();
            return Err(format!("server exited before becoming ready:\n{log}"));
        }
        thread::sleep(Duration::from_millis(200));
    }
    let log = proc_handle.read_log();
    Err(format!(
        "server failed readiness within {timeout_secs}s:\n{log}"
    ))
}

pub struct PgCluster {
    pgdata: PathBuf,
    pgsock: PathBuf,
    pg_log: PathBuf,
    port: u16,
    started: bool,
}

impl PgCluster {
    pub fn init(lab: &Path, port: u16) -> Result<Self, String> {
        let pgdata = lab.join("pgdata");
        let pgsock = lab.join("pgsock");
        let pg_log = lab.join("pg.log");
        fs::create_dir_all(&pgsock)
            .map_err(|e| format!("failed to create pgsock {}: {e}", pgsock.display()))?;
        let out = Command::new("initdb")
            .args([
                "-D",
                &pgdata.to_string_lossy(),
                "--auth=trust",
                "--username=factory",
                "--no-locale",
                "--encoding=UTF8",
            ])
            .output()
            .map_err(|e| format!("failed to run initdb: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "initdb failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(Self {
            pgdata,
            pgsock,
            pg_log,
            port,
            started: false,
        })
    }

    pub fn from_existing(lab: &Path, port: u16) -> Self {
        Self {
            pgdata: lab.join("pgdata"),
            pgsock: lab.join("pgsock"),
            pg_log: lab.join("pg.log"),
            port,
            started: false,
        }
    }

    pub fn start(&mut self, timeout_secs: u64) -> Result<(), String> {
        let opts = format!("-h 127.0.0.1 -p {} -k {}", self.port, self.pgsock.display());
        let out = Command::new("pg_ctl")
            .args([
                "-D",
                &self.pgdata.to_string_lossy(),
                "-w",
                "-t",
                &timeout_secs.to_string(),
                "-o",
                &opts,
                "-l",
                &self.pg_log.to_string_lossy(),
                "start",
            ])
            .output()
            .map_err(|e| format!("failed to start postgres: {e}"))?;
        if !out.status.success() {
            let log = fs::read_to_string(&self.pg_log).unwrap_or_default();
            return Err(format!(
                "pg_ctl start failed: {}\n{log}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        self.started = true;
        Ok(())
    }

    pub fn createdb(&self, name: &str) -> Result<(), String> {
        let out = Command::new("createdb")
            .args([
                "-h",
                "127.0.0.1",
                "-p",
                &self.port.to_string(),
                "-U",
                "factory",
                name,
            ])
            .output()
            .map_err(|e| format!("failed to run createdb: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "createdb failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(())
    }

    pub fn dropdb(&self, name: &str, if_exists: bool) -> Result<(), String> {
        let mut cmd = Command::new("dropdb");
        cmd.args([
            "-h",
            "127.0.0.1",
            "-p",
            &self.port.to_string(),
            "-U",
            "factory",
        ]);
        if if_exists {
            cmd.arg("--if-exists");
        }
        cmd.arg(name);
        let out = cmd
            .output()
            .map_err(|e| format!("failed to run dropdb: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "dropdb failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(())
    }

    pub fn database_url(&self, name: &str) -> String {
        format!("postgres://factory@127.0.0.1:{}/{name}", self.port)
    }

    pub fn native_database_url(&self, name: &str) -> String {
        format!("postgres://factory:factory@127.0.0.1:{}/{name}", self.port)
    }

    pub fn stop(&mut self) {
        if self.started {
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
            self.started = false;
        }
    }
}

impl Drop for PgCluster {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn run_psql_sql(db_url: &str, sql: &str) -> Result<String, String> {
    let mut child = Command::new("psql")
        .args(["-XqAt", "-v", "ON_ERROR_STOP=1", db_url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn psql: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(sql.as_bytes())
            .map_err(|e| format!("failed to write SQL to psql: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("failed to wait on psql: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "psql failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn run_psql_file(db_url: &str, file: &Path) -> Result<String, String> {
    let out = Command::new("psql")
        .args([
            "-XqAt",
            "-v",
            "ON_ERROR_STOP=1",
            db_url,
            "-f",
            &file.to_string_lossy(),
        ])
        .output()
        .map_err(|e| format!("failed to run psql -f {}: {e}", file.display()))?;
    if !out.status.success() {
        return Err(format!(
            "psql -f {} failed: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn run_self_in_bwrap(
    lab: &Path,
    extra_binds: &[(&str, &str, bool)],
    envs: &[(&str, &str)],
    subcommand_args: &[&str],
) -> Result<(), String> {
    let exe = env::current_exe().map_err(|e| format!("failed to resolve current exe: {e}"))?;
    let mut cmd = Command::new("bwrap");
    cmd.args([
        "--unshare-net",
        "--unshare-pid",
        "--die-with-parent",
        "--clearenv",
        "--ro-bind",
        "/",
        "/",
        "--tmpfs",
        "/run",
        "--bind",
        &lab.to_string_lossy(),
        &lab.to_string_lossy(),
        "--proc",
        "/proc",
        "--dev",
        "/dev",
    ]);
    for (src, dst, ro) in extra_binds {
        cmd.arg(if *ro { "--ro-bind" } else { "--bind" });
        cmd.arg(src);
        cmd.arg(dst);
    }
    for (k, v) in envs {
        cmd.args(["--setenv", k, v]);
    }
    cmd.arg(&exe);
    cmd.args(subcommand_args);
    let status = cmd
        .status()
        .map_err(|e| format!("failed to invoke bwrap: {e}"))?;
    if !status.success() {
        return Err(format!("bwrap inner command exited with status {status}"));
    }
    Ok(())
}

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            let b = &chunk[i * 4..i * 4 + 4];
            w[i] = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = sha256_bytes(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn base64url_no_pad(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i];
        let b1 = if i + 1 < bytes.len() { bytes[i + 1] } else { 0 };
        let b2 = if i + 2 < bytes.len() { bytes[i + 2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if i + 1 < bytes.len() {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        }
        if i + 2 < bytes.len() {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        }
        i += 3;
    }
    out
}

pub fn is_uuid_v4(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (idx, &ch) in b.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if idx == 14 {
            if ch != b'4' {
                return false;
            }
        } else if idx == 19 {
            if !matches!(ch, b'8' | b'9' | b'a' | b'b' | b'A' | b'B') {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

pub fn is_uuid_any(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (idx, &ch) in b.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

pub fn is_iso_utc_millis(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 24
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && b[10] == b'T'
        && b[11..13].iter().all(u8::is_ascii_digit)
        && b[13] == b':'
        && b[14..16].iter().all(u8::is_ascii_digit)
        && b[16] == b':'
        && b[17..19].iter().all(u8::is_ascii_digit)
        && b[19] == b'.'
        && b[20..23].iter().all(u8::is_ascii_digit)
        && b[23] == b'Z'
}

pub fn normalize_uuids_and_timestamps(
    input: &str,
    keep_prefix: Option<&str>,
    id_map: &mut HashMap<String, String>,
) -> String {
    if is_iso_utc_millis(input) && !input.starts_with("2026-02-") {
        return "<time>".to_string();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 36 <= bytes.len()
            && let Ok(candidate) = std::str::from_utf8(&bytes[i..i + 36])
            && is_uuid_any(candidate)
        {
            let lower = candidate.to_ascii_lowercase();
            let keep = keep_prefix.is_some_and(|p| lower.starts_with(p));
            if keep {
                out.push_str(candidate);
            } else {
                let next_idx = id_map.len();
                let replacement = id_map
                    .entry(lower)
                    .or_insert_with(|| format!("<uuid-{next_idx}>"))
                    .clone();
                out.push_str(&replacement);
            }
            i += 36;
            continue;
        }
        let rest = &input[i..];
        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

pub fn assert_equal_text(label: &str, expected: &str, actual: &str) -> Result<(), String> {
    if expected == actual {
        return Ok(());
    }
    let exp_lines: Vec<&str> = expected.lines().collect();
    let act_lines: Vec<&str> = actual.lines().collect();
    let max = exp_lines.len().max(act_lines.len());
    let mut diff = format!("{label} mismatch:\n");
    let mut shown = 0usize;
    for idx in 0..max {
        let e = exp_lines.get(idx).copied().unwrap_or("<EOF>");
        let a = act_lines.get(idx).copied().unwrap_or("<EOF>");
        if e != a {
            diff.push_str(&format!("line {}:\n- {e}\n+ {a}\n", idx + 1));
            shown += 1;
            if shown >= 10 {
                diff.push_str("...\n");
                break;
            }
        }
    }
    Err(diff)
}
