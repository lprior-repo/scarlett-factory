mod api_op;
mod baseline;
mod clock;
mod config;
mod durable;
mod engine_op;
mod error;
mod report;
mod sampler;
mod seed;
mod stats;
mod yaml_op;

use std::path::PathBuf;
use std::process::ExitCode;

use config::Config;
use error::Result;
use sampler::{Measured, Operation, Plan, measure};
use seed::Seed;
use uuid::Uuid;

const fn plan(name: &'static str, warmup: usize, samples: usize, gated: bool) -> Plan {
    Plan { name, warmup, samples, gated }
}

async fn run_one(
    config: &Config,
    seed: &mut Seed,
    base: Plan,
    operation: &mut impl Operation,
) -> Result<Measured> {
    let scaled = Plan {
        warmup: config.scaled(base.warmup),
        samples: config.scaled(base.samples),
        ..base
    };
    measure(scaled, seed, operation).await
}

async fn pure_rows(config: &Config, seed: &mut Seed, rows: &mut Vec<Measured>) -> Result<()> {
    if config.selected("engine_step") {
        let base = plan("engine_step", 2_000, 200_000, true);
        rows.push(run_one(config, seed, base, &mut engine_op::Engine).await?);
    }
    if config.selected("yaml_load") {
        let base = plan("yaml_load", 500, 20_000, true);
        rows.push(run_one(config, seed, base, &mut yaml_op::YamlLoad).await?);
    }
    Ok(())
}

async fn service_rows(
    config: &Config,
    label: &str,
    seed: &mut Seed,
    rows: &mut Vec<Measured>,
) -> Result<()> {
    let url = config.database_url.as_str();
    if config.selected("api_read") {
        let home = scratch_dir(label)?;
        let mut api = api_op::ApiRead::start(&config.server_bin, &home, url, label, config.seed).await?;
        let base = plan("api_read", 500, 20_000, true);
        rows.push(run_one(config, seed, base, &mut api).await?);
    }
    if config.selected("fdatasync") {
        let mut file = baseline::Fdatasync::open(&config.sync_dir, label)?;
        let base = plan("fdatasync", 200, 5_000, false);
        rows.push(run_one(config, seed, base, &mut file).await?);
    }
    if config.selected("pg_commit") {
        let mut commit = baseline::PgCommit::new(url).await?;
        let base = plan("pg_commit", 200, 5_000, false);
        rows.push(run_one(config, seed, base, &mut commit).await?);
    }
    Ok(())
}

async fn durable_rows(
    config: &Config,
    label: &str,
    seed: &mut Seed,
    rows: &mut Vec<Measured>,
) -> Result<()> {
    let url = config.database_url.as_str();
    if config.selected("owner_save") {
        let mut save = durable::OwnerSave::new(url, label).await?;
        let base = plan("owner_save", 200, 5_000, true);
        rows.push(run_one(config, seed, base, &mut save).await?);
    }
    if config.selected("full_run") {
        let mut full = durable::FullRun::new(url, label).await?;
        let base = plan("full_run", 100, 2_000, true);
        rows.push(run_one(config, seed, base, &mut full).await?);
    }
    if config.selected("enqueue") {
        let mut enqueue = durable::Enqueue::new(url, label).await?;
        let base = plan("enqueue", 200, 5_000, true);
        rows.push(run_one(config, seed, base, &mut enqueue).await?);
    }
    Ok(())
}

fn scratch_dir(label: &str) -> Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!("scarlett-latency-{label}"));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

async fn run_all(config: &Config, label: &str) -> Result<Vec<Measured>> {
    let mut seed = Seed::new(config.seed);
    let mut rows = Vec::new();
    durable::install(&config.database_url).await?;
    pure_rows(config, &mut seed, &mut rows).await?;
    service_rows(config, label, &mut seed, &mut rows).await?;
    durable_rows(config, label, &mut seed, &mut rows).await?;
    Ok(rows)
}

async fn report_run(config: &Config) -> Result<report::Verdict> {
    let label = format!("lat{}", Uuid::new_v4().simple());
    let load_before = report::load_average()?;
    let cpu_before = report::cpu_counters()?;
    let rows = run_all(config, &label).await?;
    let environment = report::Environment {
        load_before,
        load_after: report::load_average()?,
        busy_percent: report::busy_percent(cpu_before, report::cpu_counters()?)?,
        cpus: report::cpus()?,
    };
    Ok(report::render(config, &rows, &environment))
}

fn database_url_from_env() -> Result<Option<String>> {
    match std::env::var("DATABASE_URL") {
        Ok(url) => Ok(Some(url)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error::BenchError::Usage(format!("DATABASE_URL: {error}"))),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let parsed = database_url_from_env()
        .and_then(|url| config::parse(std::env::args().skip(1), url));
    let config = match parsed {
        Ok(config) => config,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    let verdict = match report_run(&config).await {
        Ok(verdict) => verdict,
        Err(error) => {
            eprintln!("benchmark failed: {error}");
            return ExitCode::from(2);
        }
    };
    print!("{}", verdict.table);
    for miss in &verdict.misses {
        eprintln!("limit missed: {miss}");
    }
    if verdict.misses.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(1) }
}
