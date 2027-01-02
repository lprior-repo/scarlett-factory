use std::path::Path;

use scarlett_runtime::flow::owner;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::clock::{Stopwatch, nanos};
use crate::durable::connect;
use crate::error::{BenchError, Result};
use crate::http::{Client, Response};
use crate::sampler::Operation;
use crate::server::Server;

const MAX_RESPONSE_BYTES: usize = 1 << 20;
const ASK_SOURCE: &str = "nodes: {wait: {step: ask, config: {question: Latency read}}}\n";
const NOOP_SOURCE: &str = "nodes: {only: {step: noop}}\n";

fn http(message: &str) -> BenchError {
    BenchError::Http(String::from(message))
}

async fn seed_project(pool: &PgPool) -> Result<Uuid> {
    let project = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1, 'local', 'local', 'Latency fixture', now(), now())",
    )
    .bind(project)
    .execute(pool)
    .await?;
    Ok(project)
}

async fn seed_run(pool: &PgPool, project: Uuid, key: &str, source: &str) -> Result<Uuid> {
    Ok(owner::start_yaml(pool, &project.to_string(), key, source, json!({})).await?)
}

fn origin(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

pub(crate) fn read_headers(port: u16, project: Uuid) -> [(&'static str, String); 3] {
    [
        ("Origin", origin(port)),
        ("Sec-Fetch-Site", String::from("same-origin")),
        ("X-Scarlett-Project", project.to_string()),
    ]
}

fn write_headers(port: u16) -> [(&'static str, String); 3] {
    [
        ("Origin", origin(port)),
        ("Sec-Fetch-Site", String::from("same-origin")),
        ("Content-Type", String::from("application/json")),
    ]
}

fn refs<'a>(headers: &'a [(&'a str, String)]) -> Vec<(&'a str, &'a str)> {
    headers
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect()
}

fn accepted(response: &Response) -> Result<Value> {
    response.expect(202)?;
    response.json()
}

fn queued(response: &Response) -> Result<()> {
    let value = accepted(response)?;
    if value.get("queued").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(http("response does not confirm the queued command"))
    }
}

fn run_id(value: &Value) -> Result<Uuid> {
    value
        .get("run_id")
        .and_then(Value::as_str)
        .ok_or_else(|| http("response is missing run_id"))?
        .parse()
        .map_err(|_| http("run_id is not a UUID"))
}

pub(crate) struct Api {
    pub(crate) server: Server,
    pub(crate) client: Client,
}

impl Api {
    pub(crate) async fn start(bin: &Path, home: &Path, url: &str, seed: u64) -> Result<Self> {
        let server = Server::start(bin, home, url, seed).await?;
        let client = server.client().await?;
        Ok(Self { server, client })
    }

    pub(crate) async fn get(&mut self, target: &str, headers: &[(&str, String)]) -> Result<Response> {
        match self
            .client
            .get(target, &refs(headers), MAX_RESPONSE_BYTES)
            .await
        {
            Ok(response) => Ok(response),
            Err(error) => {
                self.client.reconnect().await?;
                Err(error)
            }
        }
    }

    pub(crate) async fn post(
        &mut self,
        target: &str,
        headers: &[(&str, String)],
        payload: &[u8],
    ) -> Result<Response> {
        match self
            .client
            .send("POST", target, &refs(headers), payload, MAX_RESPONSE_BYTES)
            .await
        {
            Ok(response) => Ok(response),
            Err(error) => {
                self.client.reconnect().await?;
                Err(error)
            }
        }
    }

    async fn wait_until_inspected(&mut self, project: Uuid, run: Uuid) -> Result<()> {
        let target = format!("/api/flow/{project}/runs/{run}");
        let headers = read_headers(self.server.port, project);
        for _ in 0..crate::server::READY_ATTEMPTS {
            match self.get(&target, &headers).await {
                Ok(response) if response.status == 200 => {
                    if response.text()?.contains(&run.to_string()) {
                        return Ok(());
                    }
                }
                Ok(_) => {}
                Err(_) => self.client.reconnect().await?,
            }
            tokio::time::sleep(crate::server::READY_PAUSE).await;
        }
        Err(BenchError::Server(String::from(
            "flow inspect endpoint never answered 200 with the run",
        )))
    }
}

pub struct FlowRead {
    api: Api,
    project: Uuid,
    run: Uuid,
}

impl FlowRead {
    pub async fn start(bin: &Path, home: &Path, url: &str, label: &str, seed: u64) -> Result<Self> {
        let mut api = Api::start(bin, home, url, seed).await?;
        let pool = connect(url).await?;
        let project = seed_project(&pool).await?;
        let run = seed_run(&pool, project, &format!("{label}-read"), ASK_SOURCE).await?;
        pool.close().await;
        api.wait_until_inspected(project, run).await?;
        Ok(Self { api, project, run })
    }

    async fn fetch(&mut self) -> Result<()> {
        let target = format!("/api/flow/{}/runs/{}", self.project, self.run);
        let headers = read_headers(self.api.server.port, self.project);
        let response = self.api.get(&target, &headers).await?;
        response.expect(200)?;
        if !response.text()?.contains(&self.run.to_string()) {
            return Err(http("response does not name the run"));
        }
        Ok(())
    }
}

impl Operation for FlowRead {
    async fn once(&mut self, _index: usize, _salt: u64) -> Result<u64> {
        let watch = Stopwatch::start();
        let fetched = self.fetch().await;
        let elapsed = watch.elapsed();
        fetched?;
        nanos(elapsed)
    }
}

pub struct FlowStart {
    api: Api,
    project: Uuid,
}

fn start_payload() -> String {
    json!({
        "source": NOOP_SOURCE,
        "request_id": Uuid::new_v4().to_string(),
        "approved": true,
    })
    .to_string()
}

impl FlowStart {
    pub async fn start(bin: &Path, home: &Path, url: &str, seed: u64) -> Result<Self> {
        let mut api = Api::start(bin, home, url, seed).await?;
        let pool = connect(url).await?;
        let project = seed_project(&pool).await?;
        pool.close().await;
        let target = format!("/api/flow/{project}/runs");
        let headers = write_headers(api.server.port);
        for _ in 0..crate::server::READY_ATTEMPTS {
            let payload = start_payload();
            match api.post(&target, &headers, payload.as_bytes()).await {
                Ok(response) if response.status == 202 => {
                    run_id(&response.json()?)?;
                    return Ok(Self { api, project });
                }
                Ok(_) => {}
                Err(_) => api.client.reconnect().await?,
            }
            tokio::time::sleep(crate::server::READY_PAUSE).await;
        }
        Err(BenchError::Server(String::from(
            "flow start endpoint never answered 202 with a run id",
        )))
    }

    async fn start_once(&mut self) -> Result<Uuid> {
        let target = format!("/api/flow/{}/runs", self.project);
        let headers = write_headers(self.api.server.port);
        let payload = start_payload();
        let response = self
            .api
            .post(&target, &headers, payload.as_bytes())
            .await?;
        run_id(&accepted(&response)?)
    }
}

impl Operation for FlowStart {
    async fn once(&mut self, _index: usize, _salt: u64) -> Result<u64> {
        let watch = Stopwatch::start();
        let started = self.start_once().await;
        let elapsed = watch.elapsed();
        started?;
        nanos(elapsed)
    }
}

pub struct FlowCancel {
    api: Api,
    pool: PgPool,
    project: Uuid,
    run: Uuid,
}

impl FlowCancel {
    pub async fn start(bin: &Path, home: &Path, url: &str, label: &str, seed: u64) -> Result<Self> {
        let mut api = Api::start(bin, home, url, seed).await?;
        let pool = connect(url).await?;
        let project = seed_project(&pool).await?;
        let run = seed_run(&pool, project, &format!("{label}-cancel"), ASK_SOURCE).await?;
        api.wait_until_inspected(project, run).await?;
        Ok(Self {
            api,
            pool,
            project,
            run,
        })
    }

    async fn prepare(&mut self, salt: u64) -> Result<()> {
        let key = format!("cancel-{salt}-{}", Uuid::new_v4().simple());
        self.run = seed_run(&self.pool, self.project, &key, ASK_SOURCE).await?;
        Ok(())
    }

    async fn cancel_once(&mut self) -> Result<()> {
        let target = format!("/api/flow/{}/runs/{}/cancel", self.project, self.run);
        let headers = write_headers(self.api.server.port);
        let payload = json!({"execution": 0}).to_string();
        let response = self
            .api
            .post(&target, &headers, payload.as_bytes())
            .await?;
        queued(&response)
    }
}

impl Operation for FlowCancel {
    async fn once(&mut self, _index: usize, salt: u64) -> Result<u64> {
        self.prepare(salt).await?;
        let watch = Stopwatch::start();
        let cancelled = self.cancel_once().await;
        let elapsed = watch.elapsed();
        cancelled?;
        nanos(elapsed)
    }
}
