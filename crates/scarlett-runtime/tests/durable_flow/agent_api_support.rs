
use scarlett_flow::engine::{Outcome, Status};
use scarlett_runtime::flow::{
    owner::{Owner, StandardPolicy},
    steps::{Job, results},
    store::steps,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

pub type Test = Result<(), Box<dyn std::error::Error>>;
pub const PROJECT: &str = "agent_api";

pub fn policy() -> StandardPolicy {
    StandardPolicy {
        model_cost: 1,
        ..StandardPolicy::default()
    }
}

pub async fn budget(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ($1, 1000) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(PROJECT)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn shard_of(pool: &PgPool, run: Uuid) -> Result<i16, sqlx::Error> {
    sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
}

pub async fn owner(pool: &PgPool, run: Uuid, name: &str) -> Result<Owner<StandardPolicy>, Box<dyn std::error::Error>> {
    let mut owner = Owner::new(pool.to_owned(), name.to_owned(), "agent_api".into(), policy());
    if !owner.claim(shard_of(pool, run).await?).await? {
        return Err("shard claim refused".into());
    }
    Ok(owner)
}

pub async fn drive(
    owner: &mut Owner<StandardPolicy>,
    pool: &PgPool,
    run: Uuid,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut ran = Vec::new();
    let mut idle = 0;
    for _ in 0..200 {
        owner.tick().await?;
        let mut worked = false;
        while let Some(claim) = steps::claim(pool, "model", "agent_api", "worker", 30_000).await? {
            let job: Job = serde_json::from_str(&claim.body)?;
            let saw = job.config.get("input").cloned().unwrap_or(Value::Null);
            ran.push(job.node.clone());
            let out = Outcome::new(Status::Success, json!({"node": job.node, "saw": saw}));
            steps::complete(pool, &claim, &results::finish(claim.key, out)?).await?;
            worked = true;
        }
        if status(pool, run).await? != "running" {
            break;
        }
        idle = if worked { 0 } else { idle + 1 };
        if idle >= 3 {
            break;
        }
    }
    Ok(ran)
}

pub async fn status(pool: &PgPool, run: Uuid) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
}

pub async fn result(pool: &PgPool, run: Uuid) -> Result<Value, Box<dyn std::error::Error>> {
    let bytes: Option<Vec<u8>> = sqlx::query_scalar("SELECT result FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let bytes = bytes.ok_or("run has no result")?;
    Ok(serde_json::from_str(&super::unpack(&bytes))?)
}

pub async fn log_fingerprint(pool: &PgPool, run: Uuid) -> Result<Vec<(i32, i64, Vec<u8>)>, sqlx::Error> {
    sqlx::query_as("SELECT execution, first_seq, body FROM flow.record WHERE run_id = $1 ORDER BY execution, first_seq")
        .bind(run)
        .fetch_all(pool)
        .await
}

pub struct Fleet {
    pub owner: Owner<StandardPolicy>,
    claimed: std::collections::BTreeSet<i16>,
}

impl Fleet {
    pub fn new(pool: &PgPool, name: &str) -> Self {
        Self {
            owner: Owner::new(pool.to_owned(), name.to_owned(), "agent_api".into(), policy()),
            claimed: std::collections::BTreeSet::new(),
        }
    }

    pub async fn tick(&mut self, pool: &PgPool) -> Result<(), Box<dyn std::error::Error>> {
        let shards: Vec<i16> = sqlx::query_scalar("SELECT DISTINCT shard FROM flow.run WHERE status = 'running'")
            .fetch_all(pool)
            .await?;
        for shard in shards {
            if !self.claimed.contains(&shard) && self.owner.claim(shard).await? {
                self.claimed.insert(shard);
            }
        }
        self.owner.tick().await?;
        Ok(())
    }

    pub async fn drive(&mut self, pool: &PgPool, run: Uuid) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let mut ran = Vec::new();
        let mut idle = 0;
        for _ in 0..400 {
            self.tick(pool).await?;
            let mut worked = false;
            while let Some(claim) = steps::claim(pool, "model", "agent_api", "worker", 30_000).await? {
                let job: Job = serde_json::from_str(&claim.body)?;
                let saw = job.config.get("input").cloned().unwrap_or(Value::Null);
                ran.push(job.node.clone());
                let out = Outcome::new(Status::Success, json!({"node": job.node, "saw": saw}));
                steps::complete(pool, &claim, &results::finish(claim.key, out)?).await?;
                worked = true;
            }
            if status(pool, run).await? != "running" {
                break;
            }
            idle = if worked { 0 } else { idle + 1 };
            if idle >= 4 {
                break;
            }
        }
        Ok(ran)
    }

    pub async fn hold_until(
        &mut self,
        pool: &PgPool,
        node: &str,
    ) -> Result<(scarlett_runtime::flow::store::types::StepKey, Vec<String>), Box<dyn std::error::Error>> {
        let mut ran = Vec::new();
        for _ in 0..400 {
            self.tick(pool).await?;
            while let Some(claim) = steps::claim(pool, "model", "agent_api", "worker", 30_000).await? {
                let job: Job = serde_json::from_str(&claim.body)?;
                if job.node == node {
                    return Ok((claim.key, ran));
                }
                let saw = job.config.get("input").cloned().unwrap_or(Value::Null);
                ran.push(job.node.clone());
                let out = Outcome::new(Status::Success, json!({"node": job.node, "saw": saw}));
                steps::complete(pool, &claim, &results::finish(claim.key, out)?).await?;
            }
        }
        Err("node was never claimed".into())
    }
}

pub async fn lapse(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE flow.shard SET lease_until = clock_timestamp() - interval '1 second'")
        .execute(pool)
        .await?;
    sqlx::query("UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second' WHERE state = 'running' AND claim_until IS NOT NULL")
        .execute(pool)
        .await?;
    Ok(())
}
