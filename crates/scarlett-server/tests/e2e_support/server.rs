use std::net::TcpListener;
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use rig_reqwest::reqwest::{self, Method};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::{Database, Provider};

const READY_TIMEOUT: Duration = Duration::from_secs(120);
const ENCRYPTION_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const FOREIGN_ORIGIN: &str = "https://example.invalid";

pub enum Caller {
    Local {
        project: Option<Uuid>,
    },
    Anonymous,
    Bare,
    Token {
        token: String,
        project: Option<Uuid>,
    },
}

impl Caller {
    pub fn bare() -> Self {
        Self::Bare
    }

    pub fn local() -> Self {
        Self::Local { project: None }
    }

    pub fn project(project: Uuid) -> Self {
        Self::Local {
            project: Some(project),
        }
    }

    pub fn token(token: &str, project: Uuid) -> Self {
        Self::Token {
            token: token.to_owned(),
            project: Some(project),
        }
    }
}

pub struct Call {
    pub status: u16,
    pub headers: reqwest::header::HeaderMap,
    pub bytes: Vec<u8>,
    pub text: String,
    pub json: Value,
    method: String,
    path: String,
    recorder: Arc<Recorder>,
}

impl Call {
    pub fn confirm(&self) {
        if !matches!(self.status, 401 | 403 | 405) {
            self.recorder.confirm(&self.method, &self.path);
        }
    }
}

struct Recorder {
    enabled: AtomicBool,
}

impl Recorder {
    fn confirm(&self, method: &str, path: &str) {
        use std::io::Write as _;
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        let Some(file) = std::env::var_os("SCARLETT_E2E_CALLS_FILE") else {
            return;
        };
        let path = path.split('?').next().unwrap_or(path);
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
        {
            let _ = writeln!(file, "{method} {path}");
        }
    }
}

struct Process(Child);

impl Process {
    fn spawn(command: &mut Command) -> anyhow::Result<Self> {
        Ok(Self(command.stdin(Stdio::null()).process_group(0).spawn()?))
    }

    fn stop(&mut self) {
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{}", self.0.id())])
            .stderr(Stdio::null())
            .status();
        let _ = self.0.kill();
        let _ = self.0.wait();
    }

    fn exited(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(Some(_)) | Err(_))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct Stack {
    database: Database,
    provider: Provider,
    home: tempfile::TempDir,
    port: u16,
    extra_env: Vec<(String, String)>,
    process: Option<Process>,
    client: reqwest::Client,
    pool: sqlx::PgPool,
    recorder: Arc<Recorder>,
}

fn free_port() -> anyhow::Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

impl Stack {
    pub async fn start() -> anyhow::Result<Self> {
        Self::start_with(Vec::new()).await
    }

    pub async fn start_with(extra_env: Vec<(String, String)>) -> anyhow::Result<Self> {
        anyhow::ensure!(
            matches!(
                tokio::runtime::Handle::current().runtime_flavor(),
                tokio::runtime::RuntimeFlavor::MultiThread
            ),
            "e2e tests need #[tokio::test(flavor = \"multi_thread\")]"
        );
        let database = Database::create().await?;
        let provider = Provider::start().await?;
        let pool = database.connect().await?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .pool_max_idle_per_host(0)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(60))
            .build()?;
        let mut stack = Self {
            database,
            provider,
            home: tempfile::tempdir()?,
            port: free_port()?,
            extra_env,
            recorder: Arc::new(Recorder {
                enabled: AtomicBool::new(true),
            }),
            process: None,
            client,
            pool,
        };
        stack.boot().await?;
        Ok(stack)
    }

    async fn boot(&mut self) -> anyhow::Result<()> {
        let home = self.home.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_dev"));
        command
            .current_dir(home)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").context("PATH missing")?)
            .env("HOME", home)
            .env("DATABASE_URL", self.database.url())
            .env("FACTORY_CREDENTIAL_ENCRYPTION_KEY", ENCRYPTION_KEY)
            .env("SCARLETT_SKIP_DOTENV", "true")
            .env("SCARLETT_OFFLINE", "true")
            .env("SCARLETT_AUTO_REFRESH_PROVIDERS", "false")
            .env("SCARLETT_LOCAL_OBSERVABILITY", "1")
            .env("SCARLETT_TURN_PROVIDER_URL", self.provider.base())
            .env("SCARLETT_TURN_PROVIDER_KEY", "scripted")
            .env("SCARLETT_TURN_MODEL", "scripted")
            .env("SCARLETT_LISTEN_ADDRESS", "127.0.0.1")
            .env("SCARLETT_APP_DATA_DIR", home.join("app"))
            .env("PORT", self.port.to_string());
        for (key, value) in &self.extra_env {
            command.env(key, value);
        }
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(home.join("server.log"))?;
        let mut process = Process::spawn(command.stdout(log.try_clone()?).stderr(log))?;
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            anyhow::ensure!(
                !process.exited(),
                "server exited before ready; log: {}",
                self.log_tail()
            );
            let ready = self
                .client
                .get(format!("{}/ready", self.base()))
                .send()
                .await
                .is_ok_and(|response| response.status().is_success());
            if ready {
                self.process = Some(process);
                return Ok(());
            }
            anyhow::ensure!(
                Instant::now() < deadline,
                "server not ready; log: {}",
                self.log_tail()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub fn log_tail(&self) -> String {
        let text = std::fs::read_to_string(self.home.path().join("server.log")).unwrap_or_default();
        let start = text.len().saturating_sub(4000);
        text.get(start..).unwrap_or_default().to_owned()
    }

    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn provider(&self) -> &Provider {
        &self.provider
    }

    pub fn pool(&self) -> &sqlx::PgPool {
        &self.pool
    }

    pub fn database_url(&self) -> &str {
        self.database.url()
    }

    pub fn home(&self) -> &std::path::Path {
        self.home.path()
    }

    pub fn stop(&mut self) {
        self.process = None;
    }

    pub async fn restart(&mut self) -> anyhow::Result<()> {
        self.stop();
        self.boot().await
    }

    pub async fn project(&self, name: &str) -> anyhow::Result<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
             VALUES ($1, 'local', 'local', $2, now(), now())",
        )
        .bind(id)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    pub async fn token(&self, projects: &[Uuid]) -> anyhow::Result<String> {
        let token = format!("e2e-{}", Uuid::new_v4().simple());
        sqlx::query(
            "INSERT INTO scarlett_api_credentials \
             (id, token_hash, kind, org_id, user_id, project_ids, default_project_id, expires_at, created_at) \
             VALUES ($1, $2, 'token', 'local', 'local', $3, $4, now() + interval '1 day', now())",
        )
        .bind(Uuid::new_v4())
        .bind(Sha256::digest(token.as_bytes()).as_slice().to_vec())
        .bind(projects)
        .bind(projects.first().copied())
        .execute(&self.pool)
        .await?;
        Ok(token)
    }

    pub async fn worker_token(&self, run: Uuid, projects: &[Uuid]) -> anyhow::Result<String> {
        let token = format!("e2e-worker-{}", Uuid::new_v4().simple());
        sqlx::query(
            "INSERT INTO scarlett_api_credentials \
             (id, token_hash, kind, org_id, user_id, project_ids, default_project_id, run_id, expires_at, created_at) \
             VALUES ($1, $2, 'worker', 'local', 'local', $3, $4, $5, now() + interval '1 day', now())",
        )
        .bind(Uuid::new_v4())
        .bind(Sha256::digest(token.as_bytes()).as_slice().to_vec())
        .bind(projects)
        .bind(projects.first().copied())
        .bind(run)
        .execute(&self.pool)
        .await?;
        Ok(token)
    }

    pub async fn call(
        &self,
        caller: &Caller,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<Call> {
        let bytes = body.map(|body| body.to_string().into_bytes());
        self.send(caller, method, path, bytes, "application/json", &[])
            .await
    }

    pub(crate) fn build_request(
        &self,
        caller: &Caller,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
        content_type: &str,
        extra: &[(&str, &str)],
    ) -> anyhow::Result<reqwest::RequestBuilder> {
        let base = self.base();
        let method: Method = method.parse()?;
        let mut request = self
            .client
            .request(method, format!("{base}{path}"))
            .header("accept", "application/json");
        request = match caller {
            Caller::Local { project } => {
                let request = request
                    .header("origin", &base)
                    .header("sec-fetch-site", "same-origin");
                match project {
                    Some(project) => request.header("x-scarlett-project", project.to_string()),
                    None => request,
                }
            }
            Caller::Bare => request,
            Caller::Anonymous => request
                .header("origin", FOREIGN_ORIGIN)
                .header("sec-fetch-site", "cross-site"),
            Caller::Token { token, project } => {
                let request = request.header("authorization", format!("Bearer {token}"));
                match project {
                    Some(project) => request.header("x-scarlett-project", project.to_string()),
                    None => request,
                }
            }
        };
        for (name, value) in extra {
            request = request.header(*name, *value);
        }
        if let Some(body) = body {
            request = request.header("content-type", content_type).body(body);
        }
        Ok(request)
    }

    pub async fn probe_headers(
        &self,
        caller: &Caller,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<(u16, rig_reqwest::reqwest::header::HeaderMap)> {
        let bytes = body.map(|body| body.to_string().into_bytes());
        let request = self.build_request(caller, method, path, bytes, "application/json", &[])?;
        let response = request.send().await?;
        Ok((response.status().as_u16(), response.headers().clone()))
    }

    pub async fn stream_response(
        &self,
        caller: &Caller,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<reqwest::Response> {
        let bytes = body.map(serde_json::to_vec).transpose()?;
        let request = self.build_request(caller, method, path, bytes, "application/json", &[])?;
        Ok(request.send().await?)
    }

    pub async fn bounded_response(
        &self,
        method: &str,
        path: &str,
        mut response: reqwest::Response,
        sse: bool,
    ) -> anyhow::Result<Call> {
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let mut bytes = Vec::new();
        for _ in 0..128 {
            let Some(chunk) = response.chunk().await? else {
                anyhow::ensure!(!sse, "stream ended without an event");
                return Ok(self.received(method, path, status, headers, bytes));
            };
            anyhow::ensure!(chunk.len() <= 262144 - bytes.len(), "response exceeds 256 KiB");
            let start = bytes.len().saturating_sub(3);
            bytes.extend_from_slice(&chunk);
            if sse {
                for end in start..bytes.len() {
                    let prefix = &bytes[..=end];
                    if prefix.ends_with(b"\n\n") || prefix.ends_with(b"\r\n\r\n") {
                        bytes.truncate(end + 1);
                        return Ok(self.received(method, path, status, headers, bytes));
                    }
                }
            }
        }
        anyhow::bail!("response exceeded 128 chunks")
    }

    pub async fn send(
        &self,
        caller: &Caller,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
        content_type: &str,
        extra: &[(&str, &str)],
    ) -> anyhow::Result<Call> {
        let request = self.build_request(caller, method, path, body, content_type, extra)?;
        let response = request.send().await?;
        self.complete_response(method, path, response).await
    }

    pub async fn complete_response(
        &self,
        method: &str,
        path: &str,
        response: reqwest::Response,
    ) -> anyhow::Result<Call> {
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let bytes = response.bytes().await?.to_vec();
        Ok(self.received(method, path, status, headers, bytes))
    }

    fn received(
        &self,
        method: &str,
        path: &str,
        status: u16,
        headers: reqwest::header::HeaderMap,
        bytes: Vec<u8>,
    ) -> Call {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let json = serde_json::from_str(&text).unwrap_or(Value::Null);
        Call {
            status,
            headers,
            bytes,
            text,
            json,
            method: method.to_owned(),
            path: path.to_owned(),
            recorder: self.recorder.clone(),
        }
    }

    pub async fn get(&self, caller: &Caller, path: &str) -> anyhow::Result<Call> {
        self.call(caller, "GET", path, None).await
    }

    pub async fn post(&self, caller: &Caller, path: &str, body: &Value) -> anyhow::Result<Call> {
        self.call(caller, "POST", path, Some(body)).await
    }

    pub async fn put(&self, caller: &Caller, path: &str, body: &Value) -> anyhow::Result<Call> {
        self.call(caller, "PUT", path, Some(body)).await
    }

    pub async fn delete(&self, caller: &Caller, path: &str) -> anyhow::Result<Call> {
        self.call(caller, "DELETE", path, None).await
    }
}
