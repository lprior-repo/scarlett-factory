use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::types::{Record, Save, ShardLease};
use scarlett_runtime::flow::store::{inbox, projects, runs, shard, turn};
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

use crate::clock::{Stopwatch, nanos};
use crate::error::{BenchError, Result};
use crate::sampler::Operation;

pub const ONE_STEP_SOURCE: &str = "nodes: {only: {step: noop}}\n";
const CLAIM_TTL_MS: i64 = 30_000;
const MAX_TICKS_PER_RUN: usize = 16;
const ENGINE_VERSION: i32 = 1;

pub async fn connect(url: &str) -> Result<PgPool> {
    Ok(PgPoolOptions::new()
        .max_connections(4)
        .min_connections(2)
        .connect(url)
        .await?)
}

pub async fn install(url: &str) -> Result<()> {
    let pool = connect(url).await?;
    owner::install(&pool).await?;
    Ok(())
}

fn durable(message: String) -> BenchError {
    BenchError::Workflow(message)
}

async fn shard_of(pool: &PgPool, run: Uuid) -> Result<i16> {
    let id = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    Ok(id)
}

async fn start(pool: &PgPool, project: &str, key: &str, salt: u64) -> Result<Uuid> {
    let context = json!({"salt": salt});
    Ok(owner::start_yaml(pool, project, key, ONE_STEP_SOURCE, context).await?)
}

pub struct Enqueue<'a> {
    pool: PgPool,
    project: String,
    label: &'a str,
}

impl<'a> Enqueue<'a> {
    pub async fn new(url: &str, label: &'a str) -> Result<Self> {
        Ok(Self {
            pool: connect(url).await?,
            project: format!("{label}-enqueue"),
            label,
        })
    }
}

impl Operation for Enqueue<'_> {
    async fn once(&mut self, index: usize, salt: u64) -> Result<u64> {
        let key = format!("{}-{index}-{salt}", self.label);
        let watch = Stopwatch::start();
        let started = start(&self.pool, &self.project, &key, salt).await;
        let elapsed = watch.elapsed();
        started?;
        nanos(elapsed)
    }
}

pub struct OwnerSave<'a> {
    pool: PgPool,
    project: String,
    label: &'a str,
    lease: ShardLease,
}

impl<'a> OwnerSave<'a> {
    pub async fn new(url: &str, label: &'a str) -> Result<Self> {
        let pool = connect(url).await?;
        let project = format!("{label}-save");
        let primer = start(&pool, &project, &format!("{label}-primer"), 0).await?;
        let shard_id = shard_of(&pool, primer).await?;
        let name = format!("{label}-save-owner");
        let lease = shard::claim(&pool, shard_id, &name, &[ENGINE_VERSION], CLAIM_TTL_MS)
            .await?
            .ok_or_else(|| durable(String::from("save shard is leased elsewhere")))?;
        Ok(Self {
            pool,
            project,
            label,
            lease,
        })
    }
}

impl Operation for OwnerSave<'_> {
    async fn once(&mut self, index: usize, salt: u64) -> Result<u64> {
        let key = format!("{}-save-{index}-{salt}", self.label);
        let run = start(&self.pool, &self.project, &key, salt).await?;
        if !shard::renew(&self.pool, &self.lease, CLAIM_TTL_MS).await? {
            return Err(durable(String::from("save lease was lost")));
        }
        let lease = runs::view(&self.pool, &self.lease, run)
            .await?
            .ok_or_else(|| durable(String::from("run has no lease view")))?;
        let pending = inbox::pending(&self.pool, &lease).await?;
        let message = pending
            .first()
            .ok_or_else(|| durable(String::from("run has no start message")))?;
        let save = Save {
            applied: vec![message.id],
            records: vec![Record {
                origin: String::from("host"),
                body: String::from("{}"),
            }],
            finish: Some((String::from("success"), String::from("null"))),
            ..Save::default()
        };
        let watch = Stopwatch::start();
        let saved = turn::save(&self.pool, &lease, &save).await;
        let elapsed = watch.elapsed();
        if !saved? {
            return Err(durable(String::from("owner save was rejected")));
        }
        nanos(elapsed)
    }
}

pub struct FullRun<'a> {
    pool: PgPool,
    owner: Owner<StandardPolicy>,
    project: String,
    label: &'a str,
}

impl<'a> FullRun<'a> {
    pub async fn new(url: &str, label: &'a str) -> Result<Self> {
        let pool = connect(url).await?;
        let project = format!("{label}-full");
        let primer = start(&pool, &project, &format!("{label}-full-primer"), 0).await?;
        let shard_id = shard_of(&pool, primer).await?;
        let mut owner = Owner::new(
            connect(url).await?,
            format!("{label}-full-owner"),
            format!("{label}-full-machine"),
            StandardPolicy::default(),
        );
        if !owner.claim(shard_id).await? {
            return Err(durable(String::from("full-run shard is leased elsewhere")));
        }
        Ok(Self {
            pool,
            owner,
            project,
            label,
        })
    }
}

impl Operation for FullRun<'_> {
    async fn once(&mut self, index: usize, salt: u64) -> Result<u64> {
        let key = format!("{}-full-{index}-{salt}", self.label);
        let watch = Stopwatch::start();
        let run = start(&self.pool, &self.project, &key, salt).await?;
        let mut total = watch.elapsed();
        for _ in 0..MAX_TICKS_PER_RUN {
            let watch = Stopwatch::start();
            let ticked = self.owner.tick().await;
            total += watch.elapsed();
            ticked?;
            let status = projects::status(&self.pool, &self.project, run).await?;
            if status.as_deref() == Some("success") {
                return nanos(total);
            }
        }
        Err(durable(format!(
            "run {run} did not succeed in {MAX_TICKS_PER_RUN} ticks"
        )))
    }
}
