use std::path::Path;

use serde_json::Value;

use crate::clock::{Stopwatch, nanos};
use crate::error::{BenchError, Result};
use crate::fixture::Fixture;
use crate::http_ops::{Api, read_headers};
use crate::sampler::Operation;

fn http(message: &str) -> BenchError {
    BenchError::Http(String::from(message))
}

pub(crate) const READS: &[(&'static str, usize, usize)] = &[
    ("api_agents", 500, 20_000),
    ("api_dataset_list", 500, 20_000),
    ("api_dataset_get", 500, 20_000),
    ("api_dataset_items", 500, 20_000),
    ("api_flow_list", 500, 20_000),
    ("api_memory_threads", 500, 20_000),
    ("api_memory_thread", 500, 20_000),
    ("api_memory_messages", 500, 20_000),
    ("api_score_run", 500, 20_000),
    ("api_score_scorer", 500, 20_000),
    ("api_trace_get", 500, 20_000),
    ("api_trace_scores", 500, 20_000),
];

pub(crate) struct Session {
    api: Api,
    fixture: Fixture,
}

fn first<'a, T>(rows: &'a [T], what: &str) -> Result<&'a T> {
    rows.first()
        .ok_or_else(|| http(&format!("fixture has no {what}")))
}

impl Session {
    pub(crate) async fn start(bin: &Path, home: &Path, url: &str, seed: u64) -> Result<Self> {
        let api = Api::start(bin, home, url, seed).await?;
        let pool = crate::durable::connect(url).await?;
        let seeded = Fixture::seed(&pool).await;
        pool.close().await;
        let fixture = seeded?;
        Ok(Self { api, fixture })
    }

    pub(crate) fn read(&mut self, name: &str) -> Result<Read<'_>> {
        let project = first(&self.fixture.projects, "project")?.id;
        let headers = read_headers(self.api.server.port, project).to_vec();
        let mut target = String::from("/api/agents");
        let mut expect = Expect::Field("agents");
        match name {
            "api_agents" => {}
            "api_dataset_list" => {
                target = String::from("/api/datasets");
                expect = Expect::List("datasets");
            }
            "api_dataset_get" => {
                let dataset = first(&self.fixture.datasets, "dataset")?;
                target = format!("/api/datasets/{}", dataset.id);
                expect = Expect::Field("id");
            }
            "api_dataset_items" => {
                let dataset = first(&self.fixture.datasets, "dataset")?;
                target = format!("/api/datasets/{}/items", dataset.id);
                expect = Expect::List("items");
            }
            "api_flow_list" => {
                target = format!("/api/flow/{project}/runs");
                expect = Expect::List("runs");
            }
            "api_memory_threads" => {
                target = String::from("/api/memory/threads");
                expect = Expect::List("threads");
            }
            "api_memory_thread" => {
                let thread = first(&self.fixture.threads, "thread")?;
                target = format!("/api/memory/threads/{}", thread.id);
                expect = Expect::Field("id");
            }
            "api_memory_messages" => {
                let thread = first(&self.fixture.threads, "thread")?;
                target = format!("/api/memory/threads/{}/messages", thread.id);
                expect = Expect::List("messages");
            }
            "api_score_run" => {
                let score = first(&self.fixture.scores, "score")?;
                target = format!("/api/scores/run/{}", score.run_id);
                expect = Expect::List("scores");
            }
            "api_score_scorer" => {
                let score = first(&self.fixture.scores, "score")?;
                target = format!("/api/scores/scorer/{}", score.scorer_id);
                expect = Expect::List("scores");
            }
            "api_trace_get" => {
                let trace = first(&self.fixture.traces, "trace")?;
                target = format!("/api/observability/traces/{}", trace.trace_id);
                expect = Expect::List("spans");
            }
            "api_trace_scores" => {
                let trace = first(&self.fixture.traces, "trace")?;
                target = format!("/api/observability/traces/{}/scores", trace.trace_id);
                expect = Expect::List("scores");
            }
            _ => return Err(BenchError::Usage(format!("unknown read operation {name}"))),
        }
        Ok(Read {
            api: &mut self.api,
            target,
            headers,
            expect,
        })
    }
}

#[derive(Clone, Copy)]
enum Expect {
    List(&'static str),
    Field(&'static str),
}

impl Expect {
    fn check(self, value: &Value) -> Result<()> {
        let key = match self {
            Self::List(key) | Self::Field(key) => key,
        };
        let present = match self {
            Self::List(_) => value.get(key).and_then(Value::as_array).is_some(),
            Self::Field(_) => value.get(key).is_some(),
        };
        if present {
            Ok(())
        } else {
            Err(http(&format!("response is missing {key}")))
        }
    }
}

pub(crate) struct Read<'a> {
    api: &'a mut Api,
    target: String,
    headers: Vec<(&'static str, String)>,
    expect: Expect,
}

impl Operation for Read<'_> {
    async fn once(&mut self, _index: usize, _salt: u64) -> Result<u64> {
        let watch = Stopwatch::start();
        let fetched = async {
            let response = self.api.get(&self.target, &self.headers).await?;
            response.expect(200)?;
            self.expect.check(&response.json()?)?;
            Ok::<(), BenchError>(())
        }
        .await;
        let elapsed = watch.elapsed();
        fetched?;
        nanos(elapsed)
    }
}
