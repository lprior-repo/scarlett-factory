mod api_op;
mod baseline;
mod clock;
mod cluster;
mod config;
mod durability;
mod durable;
mod engine_op;
mod error;
mod orchestrate;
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

const USAGE: &str = "usage: scarlett-latency bench tmpfs|disk [--profile release|production|both] [--only OP] [--scale-percent N] [--limit-us N] [--limit OP=US] [--seed N]\n       scarlett-latency profile tmpfs|disk OPERATION [--profile release|production] [--scale-percent N]\nLAB_PORT names the port of the PostgreSQL cluster the tool starts and removes.";

const fn plan(name: &'static str, warmup: usize, samples: usize, gated: bool) -> Plan {
    Plan {
        name,
        warmup,
        samples,
        gated,
    }
}

async fn run_one(
    config: &Config,
    seed: &mut Seed,
    base: Plan,
    operation: &mut impl Operation,
) -> Result<Measured> {
    let scaled = Plan {
        warmup: config.warmup(base.warmup),
        samples: config.samples(base.samples),
        gated: base.gated || config.has_own_limit(base.name),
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
        let result = async {
            let mut api =
                api_op::ApiRead::start(&config.server_bin, &home, url, label, config.seed).await?;
            let base = plan("api_read", 500, 20_000, true);
            rows.push(run_one(config, seed, base, &mut api).await?);
            Ok::<(), error::BenchError>(())
        }
        .await;
        let _ = std::fs::remove_dir_all(&home);
        result?;
    }
    Ok(())
}

async fn baseline_rows(
    config: &Config,
    label: &str,
    seed: &mut Seed,
    rows: &mut Vec<Measured>,
) -> Result<()> {
    let mut file = baseline::Fdatasync::open(&config.sync_dir, label)?;
    let base = plan("fdatasync", 200, 5_000, false);
    rows.push(run_one(config, seed, base, &mut file).await?);
    let mut commit = baseline::PgCommit::new(config.database_url.as_str()).await?;
    let base = plan("pg_commit", 200, 5_000, false);
    rows.push(run_one(config, seed, base, &mut commit).await?);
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
        let base = plan("full_run", 100, 2_000, false);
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
    baseline_rows(config, label, &mut seed, &mut rows).await?;
    pure_rows(config, &mut seed, &mut rows).await?;
    service_rows(config, label, &mut seed, &mut rows).await?;
    durable_rows(config, label, &mut seed, &mut rows).await?;
    Ok(rows)
}

async fn report_run(config: &Config, profile: &str) -> Result<report::Verdict> {
    if cfg!(debug_assertions) {
        return Err(error::BenchError::Prerequisite(String::from(
            "this binary was built without release optimisation; use the bench subcommand",
        )));
    }
    durability::require(&durable::connect(&config.database_url).await?).await?;
    let label = format!("lat{}", Uuid::new_v4().simple());
    let load_before = report::MachineLoad::read()?;
    let cpu_before = report::cpu_counters()?;
    let rows = run_all(config, &label).await?;
    let environment = report::Environment {
        load_before,
        load_after: report::MachineLoad::read()?,
        busy_percent: report::busy_percent(cpu_before, report::cpu_counters()?)?,
        cpus: report::cpus()?,
    };
    report::render(config, profile, &rows, &environment)
}

fn database_url_from_env() -> Result<Option<String>> {
    match std::env::var("DATABASE_URL") {
        Ok(url) => Ok(Some(url)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error::BenchError::Usage(format!("DATABASE_URL: {error}"))),
    }
}

fn split_profile(args: Vec<String>) -> Result<(String, Vec<String>)> {
    let mut profile = None;
    let mut rest = Vec::new();
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        if flag == "--profile" {
            profile = args.next();
        } else {
            rest.push(flag);
        }
    }
    let profile = profile
        .ok_or_else(|| error::BenchError::Usage(String::from("--profile label is required")))?;
    Ok((profile, rest))
}

async fn measure_main(args: Vec<String>) -> ExitCode {
    let parsed = split_profile(args).and_then(|(profile, rest)| {
        let url = database_url_from_env()?;
        Ok((profile, config::parse(rest.into_iter(), url)?))
    });
    let (profile, config) = match parsed {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    let verdict = match report_run(&config, &profile).await {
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
    ExitCode::from(verdict.exit_code())
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(command) = args.next() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let rest: Vec<String> = args.collect();
    if matches!(command.as_str(), "bench" | "profile")
        && let Err(error) = cluster::install_signal_cleanup()
    {
        eprintln!("{error}");
        return ExitCode::from(2);
    }
    let outcome = match command.as_str() {
        "bench" => orchestrate::bench(&rest),
        "profile" => orchestrate::profile(&rest),
        "measure" => return run_measure(rest),
        other => Err(error::BenchError::Usage(format!(
            "unknown subcommand {other}\n{USAGE}"
        ))),
    };
    match outcome {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}

fn run_measure(args: Vec<String>) -> ExitCode {
    match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime.block_on(measure_main(args)),
        Err(error) => {
            eprintln!("runtime: {error}");
            ExitCode::from(2)
        }
    }
}
