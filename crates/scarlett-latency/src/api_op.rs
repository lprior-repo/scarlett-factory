use std::net::TcpListener as StdListener;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use base64::Engine as _;
use scarlett_runtime::flow::owner;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use uuid::Uuid;

use crate::clock::{Stopwatch, nanos};
use crate::cluster;
use crate::durable::connect;
use crate::error::{BenchError, Result};
use crate::sampler::Operation;

const READY_ATTEMPTS: usize = 1_200;
const READY_PAUSE: Duration = Duration::from_millis(100);
const MAX_RESPONSE_BYTES: usize = 1 << 20;
const READ_CHUNK_BYTES: usize = 8 * 1024;
const MAX_READS: usize = MAX_RESPONSE_BYTES / 64;
const ASK_SOURCE: &str = "nodes: {wait: {step: ask, config: {question: Latency read}}}\n";
const CHUNKED_END: &[u8] = b"0\r\n\r\n";

pub struct ApiRead {
    _server: Child,
    stream: TcpStream,
    request: String,
    run_text: String,
    buffer: Vec<u8>,
}

struct Head {
    ok: bool,
    length: Option<usize>,
    chunked: bool,
}

fn http(message: &str) -> BenchError {
    BenchError::Http(String::from(message))
}

fn encryption_key(seed: u64) -> String {
    let mut bytes = [0_u8; 32];
    for (chunk, index) in bytes.chunks_mut(8).zip(0_u64..) {
        chunk.copy_from_slice(&(seed ^ index).to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn free_port() -> Result<u16> {
    Ok(StdListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

async fn seed_run(url: &str, label: &str) -> Result<(Uuid, Uuid)> {
    let pool = connect(url).await?;
    owner::install(&pool).await?;
    let project = Uuid::new_v4();
    sqlx::query("INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1, 'local', 'local', 'Latency fixture', now(), now())")
        .bind(project)
        .execute(&pool)
        .await?;
    let key = format!("{label}-api");
    let run = owner::start_yaml(&pool, &project.to_string(), &key, ASK_SOURCE, json!({})).await?;
    Ok((project, run))
}

fn spawn_server(bin: &Path, home: &Path, url: &str, port: u16, seed: u64) -> Result<Child> {
    let path =
        std::env::var_os("PATH").ok_or_else(|| BenchError::Server(String::from("PATH missing")))?;
    let log = std::fs::File::create(home.join("server.log"))?;
    Command::new(bin)
        .current_dir(home)
        .env_clear()
        .env("PATH", path)
        .env("HOME", home)
        .env("DATABASE_URL", url)
        .env("FACTORY_CREDENTIAL_ENCRYPTION_KEY", encryption_key(seed))
        .env("SCARLETT_SKIP_DOTENV", "true")
        .env("SCARLETT_OFFLINE", "true")
        .env("SCARLETT_AUTO_REFRESH_PROVIDERS", "false")
        .env("SCARLETT_LOCAL_OBSERVABILITY", "1")
        .env("SCARLETT_LISTEN_ADDRESS", "127.0.0.1")
        .env("PORT", port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| BenchError::Server(format!("cannot start {}: {error}", bin.display())))
}

async fn connect_when_ready(server: &mut Child, port: u16) -> Result<TcpStream> {
    for _ in 0..READY_ATTEMPTS {
        if server.try_wait()?.is_some() {
            return Err(BenchError::Server(String::from(
                "server exited before it was ready",
            )));
        }
        if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)).await {
            stream.set_nodelay(true)?;
            return Ok(stream);
        }
        tokio::time::sleep(READY_PAUSE).await;
    }
    Err(BenchError::Server(String::from(
        "server never accepted a connection",
    )))
}

fn get_request(project: Uuid, run: Uuid) -> String {
    format!(
        "GET /api/flow/{project}/runs/{run} HTTP/1.1\r\nHost: 127.0.0.1\r\nx-scarlett-project: {project}\r\nsec-fetch-site: same-origin\r\nConnection: keep-alive\r\n\r\n"
    )
}

fn header_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
}

fn parse_head(text: &str) -> Result<Head> {
    let mut length = None;
    for line in text.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            let parsed = value
                .trim()
                .parse()
                .map_err(|_| http("content-length is not a number"))?;
            length = Some(parsed);
        }
    }
    Ok(Head {
        ok: text.starts_with("HTTP/1.1 200"),
        length,
        chunked: text
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked"),
    })
}

impl ApiRead {
    pub async fn start(bin: &Path, home: &Path, url: &str, label: &str, seed: u64) -> Result<Self> {
        let port = free_port()?;
        let mut server = spawn_server(bin, home, url, port, seed)?;
        let stream = connect_when_ready(&mut server, port).await?;
        let (project, run) = seed_run(url, label).await?;
        if let Some(pid) = server.id() {
            cluster::register_pid(pid);
        }
        let mut api = Self {
            _server: server,
            stream,
            request: get_request(project, run),
            run_text: format!("{run}"),
            buffer: Vec::with_capacity(READ_CHUNK_BYTES),
        };
        api.wait_until_serving().await?;
        Ok(api)
    }

    async fn wait_until_serving(&mut self) -> Result<()> {
        for _ in 0..READY_ATTEMPTS {
            if self.fetch().await.is_ok() {
                return Ok(());
            }
            tokio::time::sleep(READY_PAUSE).await;
            self.stream = TcpStream::connect(self.stream.peer_addr()?).await?;
            self.stream.set_nodelay(true)?;
        }
        Err(BenchError::Server(String::from(
            "read endpoint never answered 200",
        )))
    }

    async fn fetch(&mut self) -> Result<()> {
        self.stream.write_all(self.request.as_bytes()).await?;
        self.buffer.clear();
        let head_len = self.read_until(header_end).await?;
        let head = parse_head(self.text(0, head_len)?)?;
        if !head.ok {
            return Err(http("response status is not 200"));
        }
        let body_end = self.read_body(&head, head_len).await?;
        if !self.text(head_len, body_end)?.contains(&self.run_text) {
            return Err(http("response does not name the run"));
        }
        Ok(())
    }

    fn text(&self, from: usize, to: usize) -> Result<&str> {
        let bytes = self
            .buffer
            .get(from..to)
            .ok_or_else(|| http("response range is out of bounds"))?;
        std::str::from_utf8(bytes).map_err(|_| http("response is not UTF-8"))
    }

    async fn read_more(&mut self) -> Result<()> {
        if self.buffer.len() > MAX_RESPONSE_BYTES {
            return Err(http("response exceeds limit"));
        }
        self.buffer.reserve(READ_CHUNK_BYTES);
        let read = self.stream.read_buf(&mut self.buffer).await?;
        if read == 0 {
            return Err(http("connection closed mid-response"));
        }
        Ok(())
    }

    async fn read_until(&mut self, done: impl Fn(&[u8]) -> Option<usize>) -> Result<usize> {
        for _ in 0..MAX_READS {
            if let Some(end) = done(&self.buffer) {
                return Ok(end);
            }
            self.read_more().await?;
        }
        Err(http("response did not complete within the read limit"))
    }

    async fn read_body(&mut self, head: &Head, head_len: usize) -> Result<usize> {
        if let Some(length) = head.length {
            let end = head_len
                .checked_add(length)
                .ok_or_else(|| http("response length overflows the buffer range"))?;
            return self
                .read_until(|buffer| (buffer.len() >= end).then_some(end))
                .await;
        }
        if !head.chunked {
            return Err(http("response has neither length nor chunking"));
        }
        self.read_until(|buffer| buffer.ends_with(CHUNKED_END).then_some(buffer.len()))
            .await
    }
}

impl Drop for ApiRead {
    fn drop(&mut self) {
        if let Some(pid) = self._server.id() {
            cluster::unregister_pid(pid);
        }
    }
}

impl Operation for ApiRead {
    async fn once(&mut self, _index: usize, _salt: u64) -> Result<u64> {
        let watch = Stopwatch::start();
        let fetched = self.fetch().await;
        let elapsed = watch.elapsed();
        fetched?;
        nanos(elapsed)
    }
}
