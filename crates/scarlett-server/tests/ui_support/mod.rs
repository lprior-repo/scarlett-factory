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
    fn spawn(command: &mut Command) -> anyhow::Result<Self> {
        Ok(Self(command.stdin(Stdio::null()).process_group(0).spawn()?))
    }

    pub fn pid(&self) -> u32 {
        self.0.id()
    }

    fn exited(&mut self) -> anyhow::Result<bool> {
        Ok(self.0.try_wait()?.is_some())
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
    session: String,
    closed: AtomicBool,
    allow_requests: AtomicBool,
    database: Database,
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

pub fn bundle_dir() -> anyhow::Result<PathBuf> {
    let raw = std::env::var("SCARLETT_DIOXUS_UI_DIST")
        .or_else(|_| std::env::var("SCARLETT_BOARD_BROWSER_DIST"))
        .context("web bundle missing: set SCARLETT_DIOXUS_UI_DIST to a built web dist directory")?;
    let path = PathBuf::from(&raw)
        .canonicalize()
        .with_context(|| format!("web bundle directory missing: {raw}"))?;
    anyhow::ensure!(
        path.join("index.html").is_file(),
        "web bundle missing index.html: {}",
        path.display()
    );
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
        if client
            .get(format!("{base}/ready"))
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
        {
            return Ok((home, server, base));
        }
        anyhow::ensure!(!server.exited()?, "server exited before ready");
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
        if client
            .get(format!("{base}/status"))
            .send()
            .await
            .is_ok_and(|reply| reply.status().is_success())
        {
            break;
        }
        anyhow::ensure!(!driver.exited()?, "chromedriver exited");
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

fn check_console(entries: &[Value], allow_requests: bool) -> anyhow::Result<()> {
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
            && !(allow_requests && message.contains("Failed to load resource"))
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

    async fn with_options(viewport: (u32, u32)) -> anyhow::Result<Self> {
        require_browser()?;
        let dist = bundle_dir()?;
        let database = Database::create(&database_url()?).await?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()?;
        let (home, server, base) = start_server(&dist, &database.url, &client).await?;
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
        let support = Self {
            _home: home,
            _server: server,
            client,
            base,
            _profile: profile,
            _driver: driver,
            session,
            closed: AtomicBool::new(false),
            allow_requests: AtomicBool::new(false),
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

    pub fn allow_failed_requests(&self) {
        self.allow_requests.store(true, Ordering::Relaxed);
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
        let (code, virtual_key, text): (&str, i64, &str) = match key {
            "Tab" => ("Tab", 9, ""),
            "Enter" => ("Enter", 13, "\r"),
            "Escape" => ("Escape", 27, ""),
            "ArrowDown" => ("ArrowDown", 40, ""),
            "ArrowUp" => ("ArrowUp", 38, ""),
            "Space" => ("Space", 32, " "),
            _ => anyhow::bail!("unsupported keyboard key: {key}"),
        };
        let mut down = json!({"type": if text.is_empty() { "rawKeyDown" } else { "keyDown" }, "key": key, "code": code,
            "windowsVirtualKeyCode": virtual_key, "nativeVirtualKeyCode": virtual_key});
        if !text.is_empty() {
            down["text"] = Value::String(text.to_owned());
            down["unmodifiedText"] = Value::String(text.to_owned());
        }
        self.cdp("Input.dispatchKeyEvent", down).await?;
        self.cdp(
            "Input.dispatchKeyEvent",
            json!({"type": "keyUp", "key": key, "code": code,
                "windowsVirtualKeyCode": virtual_key, "nativeVirtualKeyCode": virtual_key}),
        )
        .await?;
        Ok(())
    }

    pub async fn type_text(&self, text: &str) -> anyhow::Result<()> {
        anyhow::ensure!(text.len() <= 4096, "typed text exceeds bound");
        for character in text.chars() {
            self.cdp(
                "Input.dispatchKeyEvent",
                json!({"type": "char", "text": character.to_string(),
                    "unmodifiedText": character.to_string()}),
            )
            .await?;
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
        check_console(&entries, self.allow_requests.load(Ordering::Relaxed))?;
        Ok(())
    }

    pub async fn finish(&self, failed: bool) -> anyhow::Result<()> {
        if failed {
            self.save_failure_screenshot().await?;
        }
        self.bounded_command(Method::DELETE, "", Value::Null)
            .await
            .context("WebDriver session closure")?;
        self.closed.store(true, Ordering::Relaxed);
        Ok(())
    }
}
