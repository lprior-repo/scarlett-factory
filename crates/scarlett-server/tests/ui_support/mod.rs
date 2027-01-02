use std::net::TcpListener;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use base64::Engine as _;
use reqwest::Method;
use rig_reqwest::reqwest;
use serde_json::{Value, json};
use sqlx::Connection as _;

pub const ELEMENT: &str = "element-6066-11e4-a52e-4f735466cecf";
const POLL: Duration = Duration::from_millis(100);
const READY_TIMEOUT: Duration = Duration::from_secs(120);
const ACTION_TIMEOUT: Duration = Duration::from_secs(30);
const CONSOLE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_CONSOLE_ENTRIES: usize = 10_000;
const MAX_CONSOLE_MESSAGE: usize = 1_048_576;
const MAX_SHOT_BYTES: usize = 9 * 1024 * 1024;
const MAX_SHOT_ENCODING: usize = 12 * 1024 * 1024;
const DEFAULT_VIEWPORT: (u32, u32) = (1200, 900);
static SHOT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{}", self.0.id())])
            .stderr(Stdio::null())
            .status();
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Process {
    pub fn spawn(command: &mut Command) -> anyhow::Result<Self> {
        Ok(Self(command.stdin(Stdio::null()).process_group(0).spawn()?))
    }

    pub fn pid(&self) -> u32 {
        self.0.id()
    }

    fn exited(&mut self) -> anyhow::Result<bool> {
        Ok(self.0.try_wait()?.is_some())
    }
}

pub struct Watchdog(Process);

impl Watchdog {
    pub fn install(parent_pid: u32, pgids: &[u32], dir: &Path) -> anyhow::Result<Self> {
        let pgid_file = dir.join("watchdog-pgids.txt");
        std::fs::write(&pgid_file, pgids.iter().map(|p| p.to_string()).collect::<Vec<_>>().join("\n"))?;
        let script = format!("while kill -0 {parent_pid} 2>/dev/null; do sleep 0.2; done; for pg in $(cat {}); do kill -KILL -- -$pg 2>/dev/null || true; done", pgid_file.display());
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(&script).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        Ok(Self(Process::spawn(&mut cmd)?))
    }

    pub fn pid(&self) -> u32 {
        self.0.pid()
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        let _ = Command::new("kill").args(["-KILL", "--", &format!("-{}", self.0.pid())]).stderr(Stdio::null()).status();
        let _ = self.0.0.kill();
        let _ = self.0.0.wait();
    }
}

pub struct Database {
    admin: String,
    name: String,
    url: String,
}

impl Database {
    async fn create(admin: &str) -> anyhow::Result<Self> {
        let (head, query) = admin.split_once('?').unwrap_or((admin, ""));
        let (prefix, _) = head.rsplit_once('/').context("database URL has no path")?;
        let name = format!("ui_{}", uuid::Uuid::new_v4().simple());
        let url = if query.is_empty() {
            format!("{prefix}/{name}")
        } else {
            format!("{prefix}/{name}?{query}")
        };
        let mut connection = sqlx::PgConnection::connect(admin)
            .await
            .context("disposable database unreachable")?;
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&mut connection)
            .await
            .context("disposable database creation failed")?;
        Ok(Self {
            admin: admin.to_owned(),
            name,
            url,
        })
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let admin = self.admin.clone();
        let statement = format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.name);
        let _ = futures_executor::block_on(async move {
            let mut connection = sqlx::PgConnection::connect(&admin).await?;
            sqlx::query(&statement).execute(&mut connection).await?;
            anyhow::Ok(())
        });
    }
}

pub struct Support {
    _home: tempfile::TempDir,
    _server: Process,
    client: reqwest::Client,
    base: String,
    _profile: tempfile::TempDir,
    _driver: Process,
    _watchdog: Watchdog,
    session: String,
    closed: AtomicBool,
    allow_requests: std::sync::Arc<std::sync::Mutex<Option<AllowedRequest>>>,
    database: Database,
}

#[derive(Clone, Debug)]
pub struct AllowedRequest {
    pub url_part: String,
    pub status: Option<u16>,
}

#[derive(Default, Clone)]
pub struct ServerOptions {
    pub extra_env: Vec<(String, String)>,
    pub port: Option<u16>,
}

impl Drop for Support {
    fn drop(&mut self) {
        if !self.closed.load(Ordering::Relaxed) {
            let _ = futures_executor::block_on(self.save_failure_screenshot());
        }
    }
}

fn free_port() -> anyhow::Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

fn encryption_key() -> String {
    let mut bytes = [0_u8; 32];
    bytes[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    bytes[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn newest_file_with_ext(root: &Path, exts: &[&str], limit: usize) -> anyhow::Result<(PathBuf, std::time::SystemTime)> {
    let mut best: Option<(PathBuf, std::time::SystemTime)> = None;
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0_usize;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            seen += 1;
            if seen > limit { break; }
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if exts.iter().any(|e| p.extension().is_some_and(|x| x.eq_ignore_ascii_case(e))) {
                if let Ok(meta) = std::fs::metadata(&p) {
                    if let Ok(mtime) = meta.modified() {
                        if best.as_ref().is_none_or(|(_, t)| mtime > *t) { best = Some((p, mtime)); }
                    }
                }
            }
        }
    }
    best.context("no matching file found")
}

fn web_source_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(root) = std::env::var("SCARLETT_UI_WEB_SRC_ROOT") {
        roots.push(PathBuf::from(root));
    }
    let mut dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    loop {
        let candidate = dir.join("crates/scarlett-web/src");
        if candidate.is_dir() { roots.push(candidate); }
        let candidate = dir.join("crates/scarlett-core/src");
        if candidate.is_dir() { roots.push(candidate); }
        if !dir.pop() { break; }
    }
    roots
}

fn bundle_fresh(bundle: &Path, roots: &[PathBuf]) -> anyhow::Result<()> {
    let (wasm, wasm_mtime) = newest_file_with_ext(bundle, &["wasm"], 4096).with_context(|| format!("web bundle missing wasm file: {}", bundle.display()))?;
    let mut newest: Option<(PathBuf, std::time::SystemTime)> = None;
    for root in roots {
        if let Ok((p, t)) = newest_file_with_ext(root, &["rs", "js", "css", "html"], 100_000) {
            if newest.as_ref().is_none_or(|(_, tt)| t > *tt) { newest = Some((p, t)); }
        }
    }
    if let Some((source, source_mtime)) = newest {
        anyhow::ensure!(source_mtime <= wasm_mtime, "stale web bundle: source file {} is newer than wasm file {}", source.display(), wasm.display());
    }
    Ok(())
}

pub fn bundle_dir() -> anyhow::Result<PathBuf> {
    let raw = std::env::var("SCARLETT_DIOXUS_UI_DIST")
        .or_else(|_| std::env::var("SCARLETT_BOARD_BROWSER_DIST"))
        .context("web bundle missing: set SCARLETT_DIOXUS_UI_DIST to a built web dist directory")?;
    bundle_dir_from(&raw)
}

pub fn bundle_dir_from(raw: &str) -> anyhow::Result<PathBuf> {
    bundle_dir_from_with_roots(raw, &web_source_roots())
}

pub fn bundle_dir_from_with_roots(raw: &str, roots: &[PathBuf]) -> anyhow::Result<PathBuf> {
    let path = PathBuf::from(raw)
        .canonicalize()
        .with_context(|| format!("web bundle directory missing: {raw}"))?;
    anyhow::ensure!(
        path.join("index.html").is_file(),
        "web bundle missing index.html: {}",
        path.display()
    );
    bundle_fresh(&path, roots)?;
    Ok(path)
}

fn require_browser() -> anyhow::Result<()> {
    let paths = std::env::var_os("PATH").unwrap_or_default();
    for tool in ["chromedriver", "chromium"] {
        anyhow::ensure!(
            std::env::split_paths(&paths).any(|dir| dir.join(tool).is_file()),
            "browser missing: {tool} must be on PATH"
        );
    }
    Ok(())
}

fn database_url() -> anyhow::Result<String> {
    let url = std::env::var("SCARLETT_PG_TEST_URL").context(
        "disposable database lab missing: run the lab with --workflow-lab so SCARLETT_PG_TEST_URL is set",
    )?;
    anyhow::ensure!(
        std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref() == Ok("yes"),
        "disposable database lab missing: set SCARLETT_TEST_DISPOSABLE_DB=yes"
    );
    Ok(url)
}

async fn driver_call(
    client: &reqwest::Client,
    method: Method,
    url: &str,
    body: Value,
) -> anyhow::Result<Value> {
    let request = client.request(method, url);
    let request = if body.is_null() {
        request
    } else {
        request.json(&body)
    };
    let response = request.send().await?;
    let status = response.status();
    let mut reply: Value = response.json().await?;
    if !status.is_success() {
        let message = reply["value"]["message"].as_str().unwrap_or("");
        let reason = if message.contains("Chrome instance exited") {
            "Chrome instance exited during session creation"
        } else if message.contains("cannot find Chrome binary") {
            "Chrome binary unavailable"
        } else if message.contains("only supports Chrome version") {
            "Chrome and ChromeDriver versions differ"
        } else {
            match reply["value"]["error"].as_str() {
                Some("element click intercepted") => "element click intercepted",
                Some("element not interactable") => "element not interactable",
                Some("invalid argument") => "invalid argument",
                Some("invalid element state") => "invalid element state",
                Some("invalid selector") => "invalid selector",
                Some("stale element reference") => "stale element reference",
                Some("no such element") => "no such element",
                Some("no such window") => "no such window",
                Some("no such frame") => "no such frame",
                Some("javascript error") => "javascript error",
                Some("script timeout") => "script timeout",
                Some("timeout") => "timeout",
                Some("unknown command") => "unknown command",
                Some("unsupported operation") => "unsupported operation",
                Some("session not created") => "session not created",
                Some("invalid session id") => "invalid session id",
                Some("move target out of bounds") => "move target out of bounds",
                Some("unknown error") => "unknown error",
                _ => "unclassified WebDriver failure",
            }
        };
        anyhow::bail!("WebDriver command failed: {status}: {reason}");
    }
    anyhow::ensure!(
        reply["value"]["error"].is_null(),
        "WebDriver returned an error"
    );
    Ok(reply["value"].take())
}

async fn start_server_with_options(
    dist: &Path,
    database_url: &str,
    client: &reqwest::Client,
    options: &ServerOptions,
) -> anyhow::Result<(tempfile::TempDir, Process, String)> {
    for attempt in 0..3 {
        let home = tempfile::tempdir()?;
        let port = options.port.or_else(|| free_port().ok()).context("no free port for server")?;
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dev"));
        cmd.current_dir(home.path()).env_clear()
            .env("PATH", std::env::var_os("PATH").context("PATH missing for server")?)
            .env("HOME", home.path())
            .env("DATABASE_URL", database_url)
            .env("FACTORY_CREDENTIAL_ENCRYPTION_KEY", encryption_key())
            .env("SCARLETT_SKIP_DOTENV", "true")
            .env("SCARLETT_OFFLINE", "true")
            .env("SCARLETT_AUTO_REFRESH_PROVIDERS", "false")
            .env("SCARLETT_LOCAL_OBSERVABILITY", "1")
            .env("SCARLETT_TURN_PROVIDER_URL", "http://127.0.0.1:9/v1")
            .env("SCARLETT_TURN_MODEL", "unused")
            .env("SCARLETT_DIOXUS_UI_DIST", dist)
            .env("SCARLETT_LISTEN_ADDRESS", "127.0.0.1")
            .env("SCARLETT_APP_DATA_DIR", home.path().join("app"))
            .env("PORT", port.to_string());
        for (k, v) in &options.extra_env { cmd.env(k, v); }
        let output = std::fs::File::create(home.path().join("server.log"))?;
        let mut server = Process::spawn(cmd.stdout(output.try_clone()?).stderr(output))?;
        let base = format!("http://127.0.0.1:{port}");
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            anyhow::ensure!(!server.exited()?, "server exited before ready");
            if client.get(format!("{base}/ready")).send().await.is_ok_and(|r| r.status().is_success()) {
                anyhow::ensure!(!server.exited()?, "server exited after ready");
                return Ok((home, server, base));
            }
            anyhow::ensure!(Instant::now() < deadline, "server did not become ready");
            tokio::time::sleep(POLL).await;
        }
    }
    anyhow::bail!("server did not become ready after retries")
}

async fn start_server(
    dist: &Path,
    database_url: &str,
    client: &reqwest::Client,
) -> anyhow::Result<(tempfile::TempDir, Process, String)> {
    let home = tempfile::tempdir()?;
    let port = free_port()?;
    let output = std::fs::File::create(home.path().join("server.log"))?;
    let mut server = Process::spawn(
        Command::new(env!("CARGO_BIN_EXE_dev"))
            .current_dir(home.path())
            .env_clear()
            .env(
                "PATH",
                std::env::var_os("PATH").context("PATH missing for server")?,
            )
            .env("HOME", home.path())
            .env("DATABASE_URL", database_url)
            .env("FACTORY_CREDENTIAL_ENCRYPTION_KEY", encryption_key())
            .env("SCARLETT_SKIP_DOTENV", "true")
            .env("SCARLETT_OFFLINE", "true")
            .env("SCARLETT_AUTO_REFRESH_PROVIDERS", "false")
            .env("SCARLETT_LOCAL_OBSERVABILITY", "1")
            .env("SCARLETT_TURN_PROVIDER_URL", "http://127.0.0.1:9/v1")
            .env("SCARLETT_TURN_MODEL", "unused")
            .env("SCARLETT_DIOXUS_UI_DIST", dist)
            .env("SCARLETT_LISTEN_ADDRESS", "127.0.0.1")
            .env("SCARLETT_APP_DATA_DIR", home.path().join("app"))
            .env("PORT", port.to_string())
            .stdout(output.try_clone()?)
            .stderr(output),
    )?;
    let base = format!("http://127.0.0.1:{port}");
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        anyhow::ensure!(!server.exited()?, "server exited before ready");
        if client.get(format!("{base}/ready")).send().await.is_ok_and(|r| r.status().is_success()) {
            anyhow::ensure!(!server.exited()?, "server exited after ready");
            return Ok((home, server, base));
        }
        anyhow::ensure!(Instant::now() < deadline, "server did not become ready");
        tokio::time::sleep(POLL).await;
    }
}

async fn start_driver(
    client: &reqwest::Client,
    profile: &Path,
    viewport: (u32, u32),
) -> anyhow::Result<(Process, String)> {
    let port = free_port()?;
    let mut driver = Process::spawn(
        Command::new("chromedriver")
            .arg(format!("--port={port}"))
            .arg("--allowed-ips=127.0.0.1")
            .env("HOME", profile),
    )?;
    let base = format!("http://127.0.0.1:{port}");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        anyhow::ensure!(!driver.exited()?, "chromedriver exited");
        if client.get(format!("{base}/status")).send().await.is_ok_and(|reply| reply.status().is_success()) {
            anyhow::ensure!(!driver.exited()?, "chromedriver exited after status");
            break;
        }
        anyhow::ensure!(Instant::now() < deadline, "chromedriver readiness timeout");
        tokio::time::sleep(POLL).await;
    }
    let reply = driver_call(
        client,
        Method::POST,
        &format!("{base}/session"),
        json!({"capabilities": {"alwaysMatch": {
            "browserName": "chrome",
            "goog:loggingPrefs": {"browser": "ALL"},
            "goog:chromeOptions": {"args": [
                "--headless", "--no-sandbox", "--disable-gpu", "--disable-dev-shm-usage",
                "--disable-background-networking", "--disable-component-update",
                "--disable-sync", "--no-first-run",
                "--proxy-server=http://127.0.0.1:9",
                "--proxy-bypass-list=127.0.0.1;localhost;[::1]",
                "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE [::1]",
                format!("--window-size={},{}", viewport.0, viewport.1),
                format!("--user-data-dir={}", profile.display())
            ]}
        }}}),
    )
    .await
    .context("browser session creation failed")?;
    let id = reply["sessionId"]
        .as_str()
        .context("WebDriver session reply missing session id")?;
    Ok((driver, format!("{base}/session/{id}")))
}

async fn console_entries(support: &Support) -> anyhow::Result<Vec<Value>> {
    let logs = tokio::time::timeout(
        CONSOLE_TIMEOUT,
        support.command(Method::POST, "/se/log", json!({"type": "browser"})),
    )
    .await
    .map_err(|_| anyhow::anyhow!("browser console observation timed out"))??;
    let entries = logs
        .as_array()
        .context("browser console response class: invalid-array")?
        .clone();
    anyhow::ensure!(
        entries.len() <= MAX_CONSOLE_ENTRIES,
        "browser console entry limit exceeded"
    );
    Ok(entries)
}

fn is_sandboxed_font_request(message: &str) -> bool {
    [
        "https://fonts.googleapis.com/",
        "https://fonts.gstatic.com/",
    ]
    .iter()
    .any(|prefix| message.starts_with(prefix))
        && message.ends_with("net::ERR_PROXY_CONNECTION_FAILED")
}

fn check_console(entries: &[Value], allow_requests: &Option<AllowedRequest>) -> anyhow::Result<()> {
    let mut first = String::new();
    let mut errors = 0_usize;
    let mut panics = 0_usize;
    let mut exceptions = 0_usize;
    let mut traps = 0_usize;
    for entry in entries {
        let message = entry["message"]
            .as_str()
            .context("browser console entry class: missing-message")?;
        anyhow::ensure!(
            message.len() <= MAX_CONSOLE_MESSAGE,
            "browser console message limit exceeded"
        );
        let lower = message.to_ascii_lowercase();
        if entry["level"] == "SEVERE"
            && !is_sandboxed_font_request(message)
            && !allow_requests.as_ref().is_some_and(|a| message.contains("Failed to load resource") && message.contains(&a.url_part) && a.status.is_none_or(|s| message.contains(&format!("status of {s}"))))
        {
            errors += 1;
            if first.is_empty() {
                first = message.chars().take(300).collect();
            }
        }
        if lower.contains("panicked at")
            || lower.contains("panic occurred")
            || lower.contains("console_error_panic_hook")
            || lower.contains("rust panic")
        {
            panics += 1;
        }
        if lower.contains("uncaught") || lower.contains("unhandled promise rejection") {
            exceptions += 1;
        }
        if lower.contains("runtimeerror:")
            || lower.contains("wasm trap")
            || lower.contains("memory access out of bounds")
        {
            traps += 1;
        }
    }
    anyhow::ensure!(
        errors + panics + exceptions + traps == 0,
        "browser console failure counts: error={errors}, panic={panics}, uncaught={exceptions}, wasm-trap={traps}, first severe: {first}"
    );
    Ok(())
}

impl Support {
    pub async fn start() -> anyhow::Result<Self> {
        Self::with_options(DEFAULT_VIEWPORT).await
    }

    pub async fn with_viewport(width: u32, height: u32) -> anyhow::Result<Self> {
        Self::validate_viewport(width, height)?;
        Self::with_options((width, height)).await
    }

    fn validate_viewport(width: u32, height: u32) -> anyhow::Result<()> {
        anyhow::ensure!(
            (320..=3840).contains(&width) && (240..=2160).contains(&height),
            "viewport out of bounds: {width}x{height}"
        );
        Ok(())
    }

    pub async fn with_server_options(viewport: (u32, u32), options: ServerOptions) -> anyhow::Result<Self> {
        Self::with_options_inner(viewport, options).await
    }

    async fn with_options(viewport: (u32, u32)) -> anyhow::Result<Self> {
        Self::with_options_inner(viewport, ServerOptions::default()).await
    }

    async fn with_options_inner(viewport: (u32, u32), options: ServerOptions) -> anyhow::Result<Self> {
        anyhow::ensure!(matches!(tokio::runtime::Handle::current().runtime_flavor(), tokio::runtime::RuntimeFlavor::MultiThread), "ui_support requires a multi_thread tokio runtime");
        require_browser()?;
        let dist = bundle_dir()?;
        let database = Database::create(&database_url()?).await?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()?;
        let (home, server, base) = start_server_with_options(&dist, &database.url, &client, &options).await?;
        let profile = tempfile::tempdir()?;
        let started = start_driver(&client, profile.path(), viewport).await;
        let (driver, session) = match started {
            Ok(value) => value,
            Err(error) => {
                drop(profile);
                drop(home);
                drop(server);
                return Err(error);
            }
        };
        let watchdog = Watchdog::install(std::process::id(), &[server.pid(), driver.pid()], home.path())?;
        let support = Self {
            _home: home,
            _server: server,
            client,
            base,
            _profile: profile,
            _driver: driver,
            _watchdog: watchdog,
            session,
            closed: AtomicBool::new(false),
            allow_requests: std::sync::Arc::new(std::sync::Mutex::new(None)),
            database,
        };
        if viewport != DEFAULT_VIEWPORT {
            if let Err(error) = support.set_viewport(viewport.0, viewport.1).await {
                drop(support);
                return Err(error);
            }
        }
        Ok(support)
    }

    pub fn allow_failed_request_with_status(&self, url_part: &str, status: u16) {
        *self.allow_requests.lock().unwrap_or_else(|e| e.into_inner()) = Some(AllowedRequest { url_part: url_part.to_owned(), status: Some(status) });
    }

    pub async fn stop_server(&mut self) {
        let _ = self._server.0.kill();
        let _ = self._server.0.wait();
    }

    pub async fn set_cookie(&self, name: &str, value: &str, path: &str) -> anyhow::Result<()> {
        self.command(Method::POST, "/cookie/add", json!({"cookie": {"name": name, "value": value, "path": path}})).await?;
        Ok(())
    }

    pub async fn open(&self, path: &str, ready_css: &str) -> anyhow::Result<()> {
        self.go(path).await?;
        self.find(ready_css).await?;
        Ok(())
    }

    pub fn database_url(&self) -> &str {
        &self.database.url
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn client(&self) -> &reqwest::Client {
        &self.client
    }

    pub fn process_ids(&self) -> (u32, u32) {
        (self._server.pid(), self._driver.pid())
    }

    pub fn profile(&self) -> &Path {
        self._profile.path()
    }

    pub async fn command(&self, method: Method, path: &str, body: Value) -> anyhow::Result<Value> {
        let operation = match path.rsplit('/').next() {
            Some("click") => "WebDriver click",
            Some("clear") => "WebDriver clear",
            Some("value") => "WebDriver value",
            Some("elements") => "WebDriver elements",
            Some("text") => "WebDriver text",
            Some("displayed") => "WebDriver displayed",
            Some("enabled") => "WebDriver enabled",
            Some("url") => "WebDriver navigation",
            Some("window") => "WebDriver window",
            Some("handles") => "WebDriver handles",
            Some("log") => "WebDriver console observation",
            Some("href") => "WebDriver link property",
            _ => "WebDriver other command",
        };
        driver_call(
            &self.client,
            method,
            &format!("{}{path}", self.session),
            body,
        )
        .await
        .context(operation)
    }

    async fn bounded_command(
        &self,
        method: Method,
        path: &str,
        body: Value,
    ) -> anyhow::Result<Value> {
        let method_name = method.clone();
        tokio::time::timeout(ACTION_TIMEOUT, self.command(method, path, body))
            .await
            .map_err(|_| anyhow::anyhow!("WebDriver command timed out: {method_name} {path}"))?
    }

    pub async fn go(&self, url: &str) -> anyhow::Result<()> {
        self.command(Method::POST, "/url", json!({"url": url}))
            .await?;
        Ok(())
    }

    pub async fn find_all(&self, css: &str) -> anyhow::Result<Vec<String>> {
        let found = self
            .bounded_command(
                Method::POST,
                "/elements",
                json!({"using": "css selector", "value": css}),
            )
            .await?;
        let items = found.as_array().context("invalid element list")?;
        anyhow::ensure!(
            items.len() <= MAX_CONSOLE_ENTRIES,
            "element list exceeds bound"
        );
        items
            .iter()
            .map(|item| {
                item[ELEMENT]
                    .as_str()
                    .map(str::to_owned)
                    .context("missing element id")
            })
            .collect()
    }

    pub async fn find(&self, css: &str) -> anyhow::Result<String> {
        let deadline = Instant::now() + ACTION_TIMEOUT;
        loop {
            let items = self.find_all(css).await?;
            if items.len() == 1 {
                if let Some(id) = items.first() {
                    return Ok(id.clone());
                }
            }
            anyhow::ensure!(
                Instant::now() < deadline,
                "element timeout: {css}, matches: {}",
                items.len()
            );
            tokio::time::sleep(POLL).await;
        }
    }

    pub async fn fill(&self, css: &str, value: &str) -> anyhow::Result<()> {
        let id = self.find(css).await?;
        self.command(Method::POST, &format!("/element/{id}/clear"), json!({}))
            .await?;
        self.command(
            Method::POST,
            &format!("/element/{id}/value"),
            json!({"text": value}),
        )
        .await?;
        Ok(())
    }

    pub async fn click(&self, css: &str) -> anyhow::Result<()> {
        let id = self.find(css).await?;
        self.command(Method::POST, &format!("/element/{id}/click"), json!({}))
            .await
            .with_context(|| format!("click selector: {css}"))?;
        Ok(())
    }

    pub async fn text(&self, element: &str) -> anyhow::Result<String> {
        let value = self
            .command(
                Method::GET,
                &format!("/element/{element}/text"),
                Value::Null,
            )
            .await?;
        Ok(value.as_str().unwrap_or("").to_owned())
    }

    pub async fn element_property(&self, element: &str, name: &str) -> anyhow::Result<Value> {
        self.command(
            Method::GET,
            &format!("/element/{element}/property/{name}"),
            Value::Null,
        )
        .await
    }

    pub async fn element_attribute(&self, element: &str, name: &str) -> anyhow::Result<Value> {
        self.command(
            Method::GET,
            &format!("/element/{element}/attribute/{name}"),
            Value::Null,
        )
        .await
    }

    pub async fn visible(&self, element: &str) -> anyhow::Result<bool> {
        let value = self
            .command(
                Method::GET,
                &format!("/element/{element}/displayed"),
                Value::Null,
            )
            .await?;
        Ok(value == true)
    }

    pub async fn enabled(&self, element: &str) -> anyhow::Result<bool> {
        let value = self
            .command(
                Method::GET,
                &format!("/element/{element}/enabled"),
                Value::Null,
            )
            .await?;
        Ok(value == true)
    }

    pub async fn visible_text(&self, css: &str, expected: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + ACTION_TIMEOUT;
        loop {
            let id = self.find(css).await?;
            let text = self.text(&id).await?;
            if text.contains(expected) && self.visible(&id).await? {
                return Ok(());
            }
            anyhow::ensure!(
                Instant::now() < deadline,
                "visible text mismatch for {css}: {text}"
            );
            tokio::time::sleep(POLL).await;
        }
    }

    pub async fn cdp(&self, command: &str, params: Value) -> anyhow::Result<Value> {
        self.command(
            Method::POST,
            "/goog/cdp/execute",
            json!({"cmd": command, "params": params}),
        )
        .await
        .with_context(|| format!("DevTools command {command}"))
    }

    pub async fn press_key(&self, key: &str) -> anyhow::Result<()> {
        let (code, virtual_key, text, shift, ctrl): (&str, i64, &str, bool, bool) = match key {
            "Tab" => ("Tab", 9, "", false, false),
            "Shift+Tab" => ("Tab", 9, "", true, false),
            "Enter" => ("Enter", 13, "\r", false, false),
            "Control+Enter" => ("Enter", 13, "\r", false, true),
            "Escape" => ("Escape", 27, "", false, false),
            "ArrowDown" => ("ArrowDown", 40, "", false, false),
            "ArrowUp" => ("ArrowUp", 38, "", false, false),
            "ArrowLeft" => ("ArrowLeft", 37, "", false, false),
            "ArrowRight" => ("ArrowRight", 39, "", false, false),
            "Home" => ("Home", 36, "", false, false),
            "End" => ("End", 35, "", false, false),
            "Backspace" => ("Backspace", 8, "", false, false),
            "Space" => ("Space", 32, " ", false, false),
            _ => anyhow::bail!("unsupported keyboard key: {key}"),
        };
        let mut down = json!({"type": if text.is_empty() { "rawKeyDown" } else { "keyDown" }, "key": if text.is_empty() { code } else { text }, "code": code,
            "windowsVirtualKeyCode": virtual_key, "nativeVirtualKeyCode": virtual_key, "shiftKey": shift, "controlKey": ctrl});
        if !text.is_empty() {
            down["text"] = Value::String(text.to_owned());
            down["unmodifiedText"] = Value::String(text.to_owned());
        }
        self.cdp("Input.dispatchKeyEvent", down).await?;
        self.cdp(
            "Input.dispatchKeyEvent",
            json!({"type": "keyUp", "key": if text.is_empty() { code } else { text }, "code": code,
                "windowsVirtualKeyCode": virtual_key, "nativeVirtualKeyCode": virtual_key, "shiftKey": shift, "controlKey": ctrl}),
        )
        .await?;
        Ok(())
    }

    pub async fn press_shift_tab(&self) -> anyhow::Result<()> { self.press_key("Shift+Tab").await }

    pub async fn type_text(&self, text: &str) -> anyhow::Result<()> {
        anyhow::ensure!(text.len() <= 4096, "typed text exceeds bound");
        for character in text.chars() {
            self.cdp("Input.dispatchKeyEvent", json!({"type": "keyDown", "key": character.to_string(), "text": character.to_string(), "unmodifiedText": character.to_string()})).await?;
            self.cdp("Input.dispatchKeyEvent", json!({"type": "keyUp", "key": character.to_string()})).await?;
        }
        Ok(())
    }

    pub async fn press_until(&self, key: &str, css: &str) -> anyhow::Result<()> {
        anyhow::ensure!(
            matches!(key, "Tab") && !css.is_empty() && css.len() <= 256,
            "invalid keyboard navigation"
        );
        let expression = format!(
            "document.activeElement?.matches({}) === true",
            serde_json::to_string(css)?
        );
        let deadline = Instant::now() + ACTION_TIMEOUT;
        let mut presses = 0_usize;
        loop {
            let matched = self.evaluate(&expression).await?;
            if matched == true {
                return Ok(());
            }
            presses += 1;
            anyhow::ensure!(
                presses <= 64 && Instant::now() < deadline,
                "keyboard navigation timeout: {css}"
            );
            self.press_key(key).await?;
        }
    }

    pub async fn evaluate(&self, expression: &str) -> anyhow::Result<Value> {
        let mut reply = self
            .cdp(
                "Runtime.evaluate",
                json!({"expression": expression, "returnByValue": true, "awaitPromise": false}),
            )
            .await?;
        anyhow::ensure!(
            reply["exceptionDetails"].is_null(),
            "DevTools evaluation failed: {expression}"
        );
        Ok(reply["result"]["value"].take())
    }

    pub async fn set_viewport(&self, width: u32, height: u32) -> anyhow::Result<()> {
        Self::validate_viewport(width, height)?;
        self.cdp(
            "Emulation.setDeviceMetricsOverride",
            json!({"width": width, "height": height, "deviceScaleFactor": 1, "mobile": false}),
        )
        .await?;
        Ok(())
    }

    pub async fn screenshot(&self, directory: &Path, name: &str) -> anyhow::Result<PathBuf> {
        anyhow::ensure!(
            directory.is_dir()
                && !name.is_empty()
                && name.len() <= 64
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
            "invalid screenshot destination"
        );
        let reply = self
            .cdp(
                "Page.captureScreenshot",
                json!({"format": "png", "captureBeyondViewport": false, "fromSurface": true}),
            )
            .await?;
        let encoded = reply["data"]
            .as_str()
            .context("DevTools screenshot missing")?;
        anyhow::ensure!(
            !encoded.is_empty() && encoded.len() <= MAX_SHOT_ENCODING,
            "screenshot encoding exceeds fixture bound"
        );
        let png = base64::engine::general_purpose::STANDARD.decode(encoded)?;
        anyhow::ensure!(
            png.len() <= MAX_SHOT_BYTES && png.starts_with(b"\x89PNG\r\n\x1a\n"),
            "invalid fixture screenshot"
        );
        let path = directory.join(format!("{name}.png"));
        std::fs::write(&path, png)?;
        Ok(path)
    }

    async fn save_failure_screenshot(&self) -> anyhow::Result<()> {
        let directory = std::env::var_os("SCARLETT_UI_FAILURE_SHOTS")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("scarlett-ui-failures"));
        std::fs::create_dir_all(&directory)?;
        let sequence = SHOT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let name = format!("ui-failure-{}-{sequence}", std::process::id());
        self.screenshot(&directory, &name).await?;
        Ok(())
    }

    pub async fn assert_no_browser_exceptions(&self) -> anyhow::Result<()> {
        let entries = console_entries(self).await?;
        check_console(&entries, &self.allow_requests.lock().unwrap_or_else(|e| e.into_inner()).clone())?;
        Ok(())
    }

    pub async fn finish(&self, failed: bool) -> anyhow::Result<()> {
        let mut result = Ok(());
        if !failed {
            let entries = console_entries(self).await?;
            let mut panics = 0_usize;
            let mut exceptions = 0_usize;
            let mut traps = 0_usize;
            for entry in &entries {
                let message = entry["message"].as_str().unwrap_or("");
                let lower = message.to_ascii_lowercase();
                if lower.contains("panicked at") || lower.contains("panic occurred") || lower.contains("console_error_panic_hook") || lower.contains("rust panic") { panics += 1; }
                if lower.contains("uncaught") || lower.contains("unhandled promise rejection") { exceptions += 1; }
                if lower.contains("runtimeerror:") || lower.contains("wasm trap") || lower.contains("memory access out of bounds") { traps += 1; }
            }
            if panics + exceptions + traps > 0 {
                result = Err(anyhow::anyhow!("browser console failure counts: error=0, panic={panics}, uncaught={exceptions}, wasm-trap={traps}"));
            }
        }
        if failed {
            let _ = self.save_failure_screenshot().await;
        }
        let close = self.bounded_command(Method::DELETE, "", Value::Null).await.context("WebDriver session closure");
        self.closed.store(true, Ordering::Relaxed);
        close?;
        result
    }

    pub async fn absent(&self, css: &str) -> anyhow::Result<()> {
        anyhow::ensure!(self.find_all(css).await?.is_empty(), "unexpected element: {css}");
        Ok(())
    }

    pub async fn cleared(&self, css: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + ACTION_TIMEOUT;
        loop {
            if self.find_all(css).await?.is_empty() { return Ok(()); }
            anyhow::ensure!(Instant::now() < deadline, "stale element remained: {css}");
            tokio::time::sleep(POLL).await;
        }
    }

    pub async fn accessible_heading(&self, heading: &str) -> anyhow::Result<()> {
        let tree = self.cdp("Accessibility.getFullAXTree", json!({})).await?;
        let nodes = tree["nodes"].as_array().context("DevTools accessibility tree missing")?;
        anyhow::ensure!(!nodes.is_empty() && nodes.len() <= 20000, "invalid accessibility tree size");
        anyhow::ensure!(nodes.iter().any(|n| n["ignored"] == false && n["role"]["value"] == "heading" && n["name"]["value"] == heading), "fixture accessibility heading missing");
        Ok(())
    }

    pub async fn intercept_fail(&self, url_part: &str, status: u16) -> anyhow::Result<()> {
        anyhow::ensure!(status >= 100 && status <= 599, "invalid intercept status");
        let script = format!(r#"(() => {{ const orig = window.fetch.bind(window); window.fetch = async (u, o) => {{ if (String(u).includes({})) {{ window.__intercepted_status = {}; return new Response('intercepted', {{status: {}, headers: {{'Content-Type': 'text/plain'}}}}); }} return orig(u, o); }}; }})()"#, serde_json::to_string(url_part)?, status, status);
        self.cdp("Page.addScriptToEvaluateOnNewDocument", json!({"source": script})).await?;
        Ok(())
    }

    pub async fn intercept_delay(&self, url_part: &str, delay_ms: u64) -> anyhow::Result<()> {
        anyhow::ensure!(delay_ms > 0 && delay_ms <= 60000, "invalid delay");
        let script = format!(r#"(() => {{ const orig = window.fetch.bind(window); window.fetch = async (u, o) => {{ if (String(u).includes({})) {{ window.__intercepted_delay_ms = {}; await new Promise(r => setTimeout(r, {})); }} return orig(u, o); }}; }})()"#, serde_json::to_string(url_part)?, delay_ms, delay_ms);
        self.cdp("Page.addScriptToEvaluateOnNewDocument", json!({"source": script})).await?;
        Ok(())
    }
}
