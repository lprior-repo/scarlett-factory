use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::{BenchError, Result};

const READY_ATTEMPTS: usize = 300;
const READY_PAUSE: Duration = Duration::from_millis(100);
const PGVECTOR_ENV: &str = "SCARLETT_PGVECTOR_DIR";
const PGVECTOR_DEFAULT: &str = "/tmp/scarlett-pgvector";
const FORBIDDEN_PORT: u16 = 5432;
const DURABILITY: [(&str, &str); 3] =
    [("fsync", "on"), ("synchronous_commit", "on"), ("full_page_writes", "on")];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Storage {
    Tmpfs,
    Disk,
}

impl Storage {
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "tmpfs" => Ok(Self::Tmpfs),
            "disk" => Ok(Self::Disk),
            other => Err(BenchError::Usage(format!("storage must be tmpfs or disk, got {other}"))),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Tmpfs => "tmpfs",
            Self::Disk => "disk",
        }
    }
}

pub struct Spec {
    pub storage: Storage,
    pub port: u16,
    pub target_dir: PathBuf,
    pub perf_out: Option<PathBuf>,
}

pub struct Cluster {
    work: PathBuf,
    port: u16,
    child: Option<Child>,
}

fn missing(message: String) -> BenchError {
    BenchError::Prerequisite(message)
}

pub fn require_tool(name: &str) -> Result<PathBuf> {
    let path = std::env::var_os("PATH").ok_or_else(|| missing(String::from("PATH is not set")))?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| missing(format!("{name} is not on PATH")))
}

pub fn lab_port() -> Result<u16> {
    let text = std::env::var("LAB_PORT").map_err(|_| missing(String::from("LAB_PORT is not set")))?;
    let port: u16 = text
        .parse()
        .map_err(|_| BenchError::Usage(format!("LAB_PORT must be a port number, got {text}")))?;
    if port == FORBIDDEN_PORT {
        return Err(BenchError::Usage(String::from("LAB_PORT must not be 5432")));
    }
    Ok(port)
}

fn pgvector_dir() -> Result<PathBuf> {
    let dir = std::env::var_os(PGVECTOR_ENV).map_or_else(|| PathBuf::from(PGVECTOR_DEFAULT), PathBuf::from);
    if dir.join("usr/share/postgresql").is_dir() && dir.join("usr/lib/postgresql").is_dir() {
        Ok(dir)
    } else {
        Err(missing(format!("{} lacks usr/share/postgresql and usr/lib/postgresql; set {PGVECTOR_ENV}", dir.display())))
    }
}

fn filesystem_type(dir: &Path) -> Result<String> {
    let output = Command::new("stat").args(["-f", "-c", "%T"]).arg(dir).output()?;
    if !output.status.success() {
        return Err(missing(format!("stat -f failed on {}", dir.display())));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().into())
}

fn base_dir(spec: &Spec) -> PathBuf {
    match spec.storage {
        Storage::Tmpfs => PathBuf::from("/dev/shm"),
        Storage::Disk => spec.target_dir.join("latency-pg"),
    }
}

fn check_filesystem(spec: &Spec, base: &Path) -> Result<()> {
    let kind = filesystem_type(base)?;
    let is_tmpfs = kind == "tmpfs";
    if is_tmpfs == (spec.storage == Storage::Tmpfs) {
        return Ok(());
    }
    Err(missing(format!("{} is {kind}, which does not match storage {}", base.display(), spec.storage.label())))
}

fn unique_name() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_nanos());
    format!("scarlett-latency-{}-{nanos}", std::process::id())
}

fn server_args(work: &Path, port: u16, vector: &Path, instrument: bool) -> Vec<String> {
    let mut settings = vec![
        String::from("listen_addresses=127.0.0.1"),
        format!("port={port}"),
        String::from("max_connections=200"),
        format!("extension_control_path={}/usr/share/postgresql:$system", vector.display()),
        format!("dynamic_library_path={}/usr/lib/postgresql:$libdir", vector.display()),
    ];
    settings.extend(DURABILITY.iter().map(|(key, value)| format!("{key}={value}")));
    if instrument {
        settings.extend(
            [
                "shared_preload_libraries=pg_stat_statements,auto_explain",
                "pg_stat_statements.track_planning=on",
                "pg_stat_statements.max=2000",
                "track_io_timing=on",
                "track_wal_io_timing=on",
                "auto_explain.log_min_duration=0",
                "auto_explain.log_analyze=on",
                "auto_explain.log_buffers=on",
                "auto_explain.log_nested_statements=on",
                "auto_explain.log_timing=off",
                "log_min_duration_statement=0",
                "log_line_prefix=%m [%p] ",
                "log_lock_waits=on",
                "deadlock_timeout=1ms",
            ]
            .map(String::from),
        );
    }
    let mut args = vec![String::from("-D"), work.join("data").display().to_string()];
    args.extend([String::from("-k"), work.join("sock").display().to_string()]);
    for setting in settings {
        args.extend([String::from("-c"), setting]);
    }
    args
}

impl Cluster {
    pub fn start(spec: &Spec, instrument: bool) -> Result<Self> {
        for tool in ["initdb", "postgres", "psql", "pg_isready", "kill", "stat"] {
            require_tool(tool)?;
        }
        let vector = pgvector_dir()?;
        if TcpListener::bind(("127.0.0.1", spec.port)).is_err() {
            return Err(missing(format!("port {} is already in use", spec.port)));
        }
        let base = base_dir(spec);
        std::fs::create_dir_all(&base)?;
        check_filesystem(spec, &base)?;
        let work = base.join(unique_name());
        std::fs::create_dir_all(work.join("sock"))?;
        let mut cluster = Self { work, port: spec.port, child: None };
        cluster.init()?;
        cluster.spawn(spec, &vector, instrument)?;
        cluster.wait_ready()?;
        cluster.verify_durability()?;
        Ok(cluster)
    }

    fn init(&self) -> Result<()> {
        let status = Command::new("initdb")
            .arg("-D")
            .arg(self.work.join("data"))
            .args(["-U", "scarlett", "--auth-local=trust", "-E", "UTF8"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if status.success() { Ok(()) } else { Err(missing(String::from("initdb failed"))) }
    }

    fn spawn(&mut self, spec: &Spec, vector: &Path, instrument: bool) -> Result<()> {
        let log = std::fs::File::create(self.work.join("postgres.log"))?;
        let server = server_args(&self.work, self.port, vector, instrument);
        let mut command = match &spec.perf_out {
            Some(out) => {
                let mut perf = Command::new("perf");
                perf.args(["record", "-q", "-F", "1999", "-e", "cpu-clock:u", "-o"])
                    .arg(out.join("postgres.data"))
                    .args(["--", "postgres"]);
                perf
            }
            None => Command::new("postgres"),
        };
        let child = command
            .args(server)
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .spawn()?;
        self.child = Some(child);
        Ok(())
    }

    fn wait_ready(&mut self) -> Result<()> {
        for _ in 0..READY_ATTEMPTS {
            if let Some(child) = self.child.as_mut() {
                if let Some(status) = child.try_wait()? {
                    return Err(missing(format!("postgres exited early ({status}); see {}", self.work.join("postgres.log").display())));
                }
            }
            let ready = Command::new("pg_isready")
                .args(["-q", "-h", "127.0.0.1", "-p", &self.port.to_string()])
                .status()?;
            if ready.success() {
                return Ok(());
            }
            std::thread::sleep(READY_PAUSE);
        }
        Err(missing(String::from("postgres did not become ready")))
    }

    fn verify_durability(&self) -> Result<()> {
        for (key, value) in DURABILITY {
            let found = self.psql(&format!("SELECT current_setting('{key}')"))?;
            if found.trim() != value {
                return Err(missing(format!("{key} is {} but the benchmark requires {value}", found.trim())));
            }
        }
        Ok(())
    }

    pub fn psql(&self, sql: &str) -> Result<String> {
        let output = Command::new("psql")
            .args(["-XAtq", "-h", "127.0.0.1", "-p", &self.port.to_string(), "-U", "scarlett", "-d", "postgres", "-c", sql])
            .output()?;
        if !output.status.success() {
            return Err(BenchError::Server(String::from_utf8_lossy(&output.stderr).into_owned()));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    pub fn url(&self) -> String {
        format!("postgres://scarlett@127.0.0.1:{}/postgres", self.port)
    }

    pub const fn port(&self) -> u16 {
        self.port
    }

    pub fn work(&self) -> &Path {
        &self.work
    }

    pub fn filesystem(&self) -> Result<String> {
        filesystem_type(&self.work)
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = Command::new("kill").args(["-INT", &child.id().to_string()]).status();
            let _ = child.wait();
        }
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_dir_all(&self.work);
    }
}
