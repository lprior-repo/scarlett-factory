use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::{Worker, model::Model},
    store::projects,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{env, error::Error, time::Duration};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const SOURCE: &str = include_str!("../../scarlett-flow/examples/cloud-parallel.yaml");
const PROJECT: &str = "cloud-parallel-smoke";
const MODEL_RESERVE: i64 = 1000;
const MAX_TURNS: usize = 48;
const RUN_LIMIT: Duration = Duration::from_secs(120);
const OUTPUTS: usize = 7;

pub(super) async fn run() -> Result<()> {
    if env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref() != Ok("yes") || env::args_os().len() != 3
    {
        return Err(
            "workflow-smoke requires a new HTML path and SCARLETT_TEST_DISPOSABLE_DB=yes".into(),
        );
    }
    if env::var("SCARLETT_ROUTER_LOCAL").is_ok_and(|s| !matches!(s.as_str(), "false" | "0")) {
        return Err("cloud-only router required".into());
    }
    let path = env::args_os().nth(2).ok_or("missing output path")?;
    let pool = PgPool::connect(&env::var("SCARLETT_PG_WORKFLOW_TEST_URL")?).await?;
    let fresh: bool = sqlx::query_scalar(
        "SELECT starts_with(current_database(), 'scarlett_smoke_') AND to_regnamespace('flow') IS NULL",
    )
    .fetch_one(&pool)
    .await?;
    if !fresh {
        return Err("requires an unused scarlett_smoke_ database".into());
    }
    let router = super::model_router::start()
        .await?
        .ok_or("set SCARLETT_ROUTER_LISTEN")?;
    let base = router.base_url();
    let result = tokio::time::timeout(RUN_LIMIT, execute(&pool, &base)).await;
    router.shutdown().await?;
    let run = result??;
    let report = owner::inspect(&pool, PROJECT, run).await?;
    verify(&pool, run, &report).await?;
    let html = owner::visualize(SOURCE, &report)?;
    assert!(html.starts_with("<!doctype html>"));
    assert!(html.ends_with("</html>"));
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await?;
    file.write_all(html.as_bytes()).await?;
    file.flush().await?;
    println!("run={run} replay=success outputs=7 model_receipts=1 result=42");
    Ok(())
}

async fn ready(base: &str) -> Result<()> {
    let url = format!("{}/status.json", base.trim_end_matches("/v1"));
    let client = rig_reqwest::reqwest::Client::builder().no_proxy().build()?;
    for _ in 0..120 {
        let response = client.get(&url).send().await?.error_for_status()?;
        let status: Value = serde_json::from_slice(&response.bytes().await?)?;
        if status.get("no_local").and_then(Value::as_bool) != Some(true) {
            return Err("router is not cloud-only".into());
        }
        if status
            .get("plan")
            .and_then(Value::as_array)
            .is_some_and(|plan| !plan.is_empty())
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err("no eligible cloud route".into())
}

async fn execute(pool: &PgPool, base: &str) -> Result<Uuid> {
    ready(base).await?;
    owner::install(pool).await?;
    let budget = sqlx::query("INSERT INTO flow.budget(project_id, ceiling) VALUES ($1, $2)")
        .bind(PROJECT)
        .bind(MODEL_RESERVE)
        .execute(pool)
        .await?;
    assert_eq!(budget.rows_affected(), 1);
    let run = owner::start_yaml(pool, PROJECT, "cloud", SOURCE, json!({"approved": true})).await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let policy = StandardPolicy {
        model_cost: MODEL_RESERVE,
        ..StandardPolicy::default()
    };
    let mut owner = Owner::new(
        PgPool::clone(pool),
        "smoke".into(),
        "loopback".into(),
        policy,
    );
    if !owner.claim(shard).await? {
        return Err("shard unavailable".into());
    }
    let worker = Worker {
        pool: PgPool::clone(pool),
        machine: "loopback".into(),
        owner: "smoke-worker".into(),
        model: Some(Model::new(
            base,
            env::var("SCARLETT_TURN_PROVIDER_KEY")?,
            PgPool::clone(pool),
        )?.with_router_scope(super::model_router::scope_header([
            "local", PROJECT, "smoke-worker",
        ])?)),
        judge: None,
        publish: None,
        remote: None,
    };
    assert!(!run.is_nil());
    for _ in 0..MAX_TURNS {
        owner.tick().await?;
        if projects::status(pool, PROJECT, run).await?.as_deref() != Some("running") {
            return Ok(run);
        }
        drive_worker(&mut owner, &worker).await?;
    }
    Err("workflow turn limit exceeded".into())
}

async fn drive_worker(owner: &mut Owner<StandardPolicy>, worker: &Worker) -> Result<()> {
    const RENEW: Duration = Duration::from_secs(8);
    let work = worker.tick("model");
    tokio::pin!(work);
    for _ in 0..=RUN_LIMIT.as_secs() / RENEW.as_secs() {
        tokio::select! {
            result = &mut work => return result.map(|_| ()).map_err(Into::into),
            () = tokio::time::sleep(RENEW) => {
                if !owner.renew().await? { return Err("owner lost its lease".into()); }
            }
        }
    }
    Err("worker deadline exceeded".into())
}

async fn verify(pool: &PgPool, run: Uuid, report: &Value) -> Result<()> {
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.model_receipt WHERE run_id=$1 AND outcome IS NOT NULL",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    let outcomes = report
        .get("outcomes")
        .and_then(Value::as_array)
        .ok_or("missing replay outcomes")?;
    if receipts != 1
        || report.get("status").and_then(Value::as_str) != Some("success")
        || outcomes.len() != OUTPUTS
    {
        return Err(format!(
            "incomplete workflow: run={run} receipts={receipts} outcomes={}",
            outcomes.len()
        )
        .into());
    }
    let result = report.get("result").ok_or("missing result")?;
    let mut seen = std::collections::BTreeSet::new();
    for outcome in outcomes {
        let name = outcome
            .get("node")
            .and_then(Value::as_str)
            .ok_or("missing node")?;
        let output = outcome.get("output").ok_or("missing output")?;
        let valid = match name {
            "seed" => output == 20,
            "double" => output == 40,
            "delta" => output == 2,
            "combine" => output == 42,
            "confirm" | "copy" | "done" => output == result,
            _ => false,
        };
        if !valid || !seen.insert(name) {
            return Err("incorrect or duplicate workflow output".into());
        }
    }
    assert_eq!(seen.len(), OUTPUTS);
    assert_eq!(seen.len(), outcomes.len());
    if result.as_str().map(str::trim) != Some("42") {
        return Err("unexpected cloud answer".into());
    }
    Ok(())
}
