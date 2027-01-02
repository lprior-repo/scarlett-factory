use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::Value;
use std::{
    ffi::OsStr,
    fs,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

pub(super) struct ChildGuard(Child);
impl ChildGuard {
    pub(super) fn spawn(cmd: &mut Command) -> Result<Self> {
        Ok(Self(cmd.spawn().with_context(|| {
            format!("could not launch {:?}", cmd.get_program())
        })?))
    }
    pub(super) fn alive(&mut self) -> Result<()> {
        ensure!(self.0.try_wait()?.is_none(), "fixture child stopped early");
        Ok(())
    }
}
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn output(cmd: &mut Command) -> Result<String> {
    let result = cmd
        .output()
        .with_context(|| format!("could not run {:?}", cmd.get_program()))?;
    ensure!(
        result.status.success(),
        "{:?} failed: {}",
        cmd.get_program(),
        result.status
    );
    let mut out = String::from_utf8(result.stdout)?;
    out.truncate(out.trim_end().len());
    Ok(out)
}

pub(super) struct Lab {
    pub root: PathBuf,
    pub dir: PathBuf,
    pub bin: PathBuf,
    pub mode: String,
    pub execution: String,
    password: String,
    key: String,
    cargo: String,
    rustc: String,
    compiler: String,
}

pub(super) struct Database<'a>(&'a Lab);
impl Drop for Database<'_> {
    fn drop(&mut self) {
        if self.0.file("db/postmaster.pid").exists()
            && output(
                self.0
                    .cmd("pg_ctl")
                    .arg("-D")
                    .arg(self.0.file("db"))
                    .args(["-w", "-m", "fast", "stop"]),
            )
            .is_err()
        {
            eprintln!("Cannot stop private database at {}", self.0.dir.display());
        }
    }
}

impl Lab {
    pub(super) fn new(bin: &Path, mode: &str, execution: &str) -> Result<Self> {
        ensure!(
            !rustix::process::getuid().is_root(),
            "unprivileged account required"
        );
        for port in [4218, 4219, 11002, 45731, 55981] {
            TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
                .with_context(|| format!("private fixture port {port} unavailable"))?;
        }
        for name in ["dev", "factory-cli", "/usr/bin/gcc", "/usr/bin/bwrap"] {
            ensure!(bin.join(name).is_file(), "missing {name}");
        }
        if execution == "scripted" {
            ensure!(
                bin.join("examples/serve").is_file(),
                "missing scripted provider"
            );
        }
        let root = std::env::current_dir()?.canonicalize()?;
        ensure!(
            root.join("verification/verified-factory").is_dir(),
            "run from repository root"
        );
        let cargo = output(Command::new("rustup").args(["which", "cargo"]))?;
        let rustc = output(Command::new("rustup").args(["which", "rustc"]))?;
        let compiler = output(Command::new(&rustc).arg("-Vv"))?;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::Builder::new()
            .prefix("witness.")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(root.parent().context("no lab parent")?)?
            .keep();
        eprintln!("{mode}: {}", dir.display());
        ensure!(
            dir.to_string_lossy()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/_.-".contains(&b)),
            "expected simple absolute lab path"
        );
        for d in ["home", "tmp", "model", "receipts", "verifier-keys"] {
            fs::create_dir(dir.join(d))?;
        }
        let mut bytes = [0; 32];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| anyhow::anyhow!("no lab entropy"))?;
        let key = STANDARD.encode(bytes);
        let password = uuid::Uuid::new_v4().simple().to_string();
        fs::write(dir.join("pw"), format!("{password}\n"))?;
        let private_key = dir.join("verifier-keys/verifier.pk8");
        let public_key = dir.join("verifier.pub");
        let rogue_private_key = dir.join("verifier-keys/rogue-verifier.pk8");
        let rogue_public_key = dir.join("rogue-verifier.pub");
        let caller_private_key = dir.join("verifier-keys/caller.pk8");
        let caller_public_key = dir.join("caller.pub");
        for (private, public) in [
            (&private_key, &public_key),
            (&rogue_private_key, &rogue_public_key),
            (&caller_private_key, &caller_public_key),
        ] {
            output(
                &mut Command::new(bin.join("dev"))
                    .arg("verify")
                    .arg("keygen")
                    .arg("--private-key")
                    .arg(private)
                    .arg("--public-key")
                    .arg(public),
            )?;
        }
        Ok(Self {
            root,
            dir,
            bin: bin.to_owned(),
            mode: mode.to_owned(),
            execution: execution.to_owned(),
            password,
            key,
            cargo,
            rustc,
            compiler,
        })
    }
    pub(super) fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
    pub(super) fn read_json(&self, name: &str) -> Result<Value> {
        let path = self.file(name);
        ensure!(
            path.metadata()?.len() <= 8 * 1024 * 1024,
            "oversized fixture file"
        );
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    }
    pub(super) fn write_json(&self, name: &str, value: &Value) -> Result<()> {
        fs::write(self.file(name), serde_json::to_vec(value)?)?;
        Ok(())
    }
    pub(super) fn cmd(&self, program: impl AsRef<OsStr>) -> Command {
        let program = program.as_ref();
        let mut cmd = Command::new(if program == "cargo" {
            OsStr::new(&self.cargo)
        } else {
            program
        });
        cmd.current_dir(&self.root)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.file("home"))
            .env("TMPDIR", self.file("tmp"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("NO_PROXY", "*")
            .env("PGUSER", "factory")
            .env("PGHOST", "127.0.0.1")
            .env("PGPORT", "55981")
            .env("SCARLETT_CARGO", &self.cargo)
            .env("SCARLETT_RUSTC", &self.rustc)
            .env("SCARLETT_ARTIFACT_STORE", self.file("artifacts"))
            .env("SCARLETT_VERIFIED_TOOLCHAIN", &self.compiler)
            .env("RUSTC", &self.rustc)
            .env("RUSTC_WRAPPER", "")
            .env("RUSTC_WORKSPACE_WRAPPER", "")
            .env("RUSTDOC", Path::new(&self.rustc).with_file_name("rustdoc"));
        cmd
    }
    pub(super) fn bin_cmd(&self, name: &str) -> Command {
        self.cmd(self.bin.join(name))
    }
    fn pg(&self, program: &str) -> Command {
        let mut cmd = self.cmd(program);
        cmd.env("PGPASSWORD", &self.password);
        cmd
    }
    pub(super) fn database(&self) -> Result<Database<'_>> {
        output(
            self.pg("initdb")
                .arg("-D")
                .arg(self.file("db"))
                .args([
                    "-U",
                    "factory",
                    "-A",
                    "scram-sha-256",
                    "--no-locale",
                    "--encoding=UTF8",
                    "--pwfile",
                ])
                .arg(self.file("pw"))
                .stdout(fs::File::create(self.file("init.log"))?),
        )?;
        let guard = Database(self);
        output(
            self.pg("pg_ctl")
                .arg("-D")
                .arg(self.file("db"))
                .arg("-o")
                .arg(format!("-h 127.0.0.1 -p 55981 -k {}", self.dir.display()))
                .arg("-l")
                .arg(self.file("pg.log"))
                .args(["-w", "start"]),
        )?;
        output(self.pg("createdb").arg("witness"))?;
        Ok(guard)
    }
    pub(super) fn enroll_verifier(&self, project: &str) -> Result<()> {
        output(self.bin_cmd("dev")
            .env("DATABASE_URL", format!("postgresql://factory:{}@127.0.0.1:55981/witness", self.password))
            .args(["verify", "enroll-worker", "--project", project, "--worker", "witness-verifier", "--public-key"])
            .arg(self.file("verifier.pub")))?;
        Ok(())
    }

    pub(super) fn sql(&self, sql: &str) -> Result<String> {
        output(
            self.pg("psql")
                .args(["-XqAt", "-v", "ON_ERROR_STOP=1", "-d", "witness", "-c", sql]),
        )
    }
    pub(super) fn wait_sql(&self, sql: &str, expected: &str) -> Result<()> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            if self.sql(sql)? == expected {
                return Ok(());
            }
            sleep(Duration::from_millis(100));
        }
        bail!("database transition timed out")
    }
    pub(super) fn http(&self, port: u16, path: &str, body: Option<&Value>) -> Result<Value> {
        let (status, body) = request(self, port, path, body)?;
        ensure!((200..300).contains(&status), "fixture HTTP {status}");
        Ok(body)
    }
    fn builder_sandbox(&self) -> Command {
        let mut command = self.cmd("/usr/bin/bwrap");
        command
            .arg("--die-with-parent")
            .arg("--new-session")
            .arg("--unshare-pid")
            .args([
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--bind",
            ])
            .arg(&self.dir)
            .arg(&self.dir)
            .arg("--tmpfs")
            .arg(self.file("verifier-keys"))
            .arg("--");
        command
    }
    fn ensure_builder_cannot_read_verifier_key(&self) -> Result<()> {
        for name in ["verifier.pk8", "rogue-verifier.pk8"] {
            let private_key = self.file(&format!("verifier-keys/{name}"));
            ensure!(
                private_key.is_file(),
                "verifier private key is missing: {name}"
            );
            let result = self
                .builder_sandbox()
                .arg("/usr/bin/cat")
                .arg(private_key)
                .output()?;
            let error = String::from_utf8_lossy(&result.stderr);
            ensure!(
                !result.status.success()
                    && (error.contains("No such file or directory")
                        || error.contains("Permission denied")),
                "builder sandbox did not deny verifier private-key access: {name}"
            );
        }
        Ok(())
    }
    pub(super) fn app(
        &self,
        port: u16,
        provider: &str,
        model: &str,
        instructions: &str,
    ) -> Result<ChildGuard> {
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.file(&format!("app-{port}.log")))?;
        self.ensure_builder_cannot_read_verifier_key()?;
        let mut command = self.builder_sandbox();
        command.arg(self.bin.join("dev"));
        if self.file("funding-policy.json").is_file() {
            command.env("SCARLETT_FUNDING_POLICY", self.file("funding-policy.json"));
        }
        let mut child = ChildGuard::spawn(
            command
                .env_remove("SCARLETT_VERIFIER_SIGNING_KEY")
                .env("PATH", "/usr/bin:/bin")
                .env("HOST", "127.0.0.1")
                .env("PORT", port.to_string())
                .env("SCARLETT_LOCAL_OBSERVABILITY", "1")
                .env("SCARLETT_VERIFIED_RECEIPTS", self.file("receipts"))
                .env(
                    "DATABASE_URL",
                    format!(
                        "postgresql://factory:{}@127.0.0.1:55981/witness",
                        self.password
                    ),
                )
                .env("FACTORY_CREDENTIAL_ENCRYPTION_KEY", &self.key)
                .env("SCARLETT_VERIFIER_PUBLIC_KEY", self.file("verifier.pub"))
                .env(
                    "SCARLETT_ARTIFACT_CALLER_PUBLIC_KEY",
                    self.file("caller.pub"),
                )
                .env("SCARLETT_COMPILER_IMAGE_DIR", self.file("worker-images"))
                .env("SCARLETT_SKIP_DOTENV", "true")
                .env("SCARLETT_SOURCE_CONTROL_FIXTURE", "github")
                .env("SCARLETT_OFFLINE", "true")
                .env("SCARLETT_TURN_PROVIDER_URL", format!("{provider}/v1"))
                .env("SCARLETT_TURN_PROVIDER_KEY", "synthetic")
                .env("SCARLETT_TURN_MODEL", model)
                .env("SCARLETT_TURN_INSTRUCTIONS", instructions)
                .env(
                    "SCARLETT_LOCAL_REPOSITORY_MAP",
                    self.file("repositories.json"),
                )
                .env("SCARLETT_GIT", "/usr/bin/git")
                .env("SCARLETT_GIT_FIXTURE", "fixture-only")
                .env("SCARLETT_SANDBOX_WORKTREE", self.file("worktree"))
                .env("SCARLETT_SANDBOX_TEMP", self.file("temp"))
                .stdout(log.try_clone()?)
                .stderr(log),
        )?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(90) {
            child.alive()?;
            if self
                .http(port, "/ready", None)
                .is_ok_and(|v| v["status"] == "ready")
            {
                return Ok(child);
            }
            sleep(Duration::from_millis(100));
        }
        bail!("app not ready")
    }
    pub(super) fn stream(&self, port: u16, session: &str) -> Result<ChildGuard> {
        self.stream_as(port, session, &port.to_string())
    }
    /// Control characters stripped, lab secrets removed, length bounded.
    pub(super) fn diagnostic(&self, text: &str, limit: usize) -> String {
        let mut clean = text.to_owned();
        for secret in [self.password.as_str(), self.key.as_str(), "synthetic"] {
            clean = clean.replace(secret, "[redacted]");
        }
        let flat: String = clean
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        match flat.char_indices().nth(limit) {
            Some((end, _)) => format!("{}...", &flat[..end]),
            None => flat,
        }
    }
    pub(super) fn stream_as(&self, port: u16, session: &str, name: &str) -> Result<ChildGuard> {
        let headers = self.file(&format!("stream-{name}.headers"));
        let mut child = ChildGuard::spawn(
            self.cmd("curl")
                .args(["-q", "-fsSN", "--max-time", "600", "-D"])
                .arg(&headers)
                .arg(format!(
                    "http://127.0.0.1:{port}/api/agent-controller/code/sessions/{session}/stream"
                ))
                .stdout(fs::File::create(self.file(&format!("events-{name}")))?)
                .stderr(fs::File::create(self.file(&format!("stream-{name}.err")))?),
        )?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            child.alive()?;
            if fs::read_to_string(&headers)
                .is_ok_and(|h| h.split_whitespace().nth(1) == Some("200"))
            {
                return Ok(child);
            }
            sleep(Duration::from_millis(10));
        }
        bail!("stream not subscribed")
    }
}

fn request(lab: &Lab, port: u16, path: &str, body: Option<&Value>) -> Result<(u16, Value)> {
    ensure!(
        matches!(port, 4218 | 4219 | 11001 | 11002) && path.starts_with('/'),
        "unexpected fixture destination"
    );
    let mut cmd = lab.cmd("curl");
    cmd.args([
        "-q",
        "--globoff",
        "-s",
        "--max-time",
        "30",
        "--max-filesize",
        "8388608",
        "-w",
        "\n%{http_code}",
    ])
    .arg(format!("http://127.0.0.1:{port}{path}"))
    .stderr(Stdio::null());
    if let Some(value) = body {
        cmd.arg("--json").arg(serde_json::to_string(value)?);
    }
    let response = output(&mut cmd)?;
    let (body, status) = response.rsplit_once('\n').context("no HTTP status")?;
    Ok((
        status.parse()?,
        if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(body)?
        },
    ))
}

pub(super) fn http_status(lab: &Lab, port: u16, path: &str, body: &Value) -> Result<(u16, Value)> {
    request(lab, port, path, Some(body))
}
