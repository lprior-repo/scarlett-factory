mod api_ops;
mod baseline;
mod clock;
mod cluster;
mod config;
mod durability;
mod durable;
mod engine_op;
mod engine_ops;
mod error;
mod fixture;
mod http;
mod http_ops;
mod orchestrate;
mod report;
mod sampler;
mod saved_baseline;
#[cfg(test)]
mod saved_baseline_tests;
mod seed;
mod server;
mod stats;
mod yaml_op;

use std::process::ExitCode;

use config::Config;
use error::Result;
use sampler::{Measured, Operation, Plan, measure};
use seed::Seed;
use uuid::Uuid;

use crate::cluster::{IDENTITY_ENV, IDENTITY_SETTING, URL_ENV};

const USAGE: &str = "usage: scarlett-latency bench tmpfs|disk [--profile release|production|both] [--only OP] [--scale-percent N] [--limit-us N] [--limit OP=US] [--p50-limit OP=US] [--seed N] [--baseline FILE | --save-baseline FILE]\n       scarlett-latency profile tmpfs|disk OPERATION [--profile release|production] [--scale-percent N]\nLAB_PORT names the port of the PostgreSQL cluster the tool starts and removes.";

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
    if config.selected("engine_start") {
        let base = plan("engine_start", 2_000, 200_000, true);
        rows.push(run_one(config, seed, base, &mut engine_ops::EngineStart).await?);
    }
    if config.selected("engine_checkpoint") {
        let base = plan("engine_checkpoint", 2_000, 200_000, true);
        rows.push(run_one(config, seed, base, &mut engine_ops::EngineCheckpoint).await?);
    }
    if config.selected("engine_cancel") {
        let base = plan("engine_cancel", 2_000, 200_000, true);
        rows.push(run_one(config, seed, base, &mut engine_ops::EngineCancel).await?);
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
    for (name, warmup, samples) in [
        ("flow_read", 500, 20_000),
        ("flow_start", 200, 5_000),
        ("flow_cancel", 200, 5_000),
    ] {
        if !config.selected(name) {
            continue;
        }
        let home = server::work_dir(label)?;
        let result = async {
            let base = plan(name, warmup, samples, true);
            match name {
                "flow_read" => {
                    let mut op = http_ops::FlowRead::start(
                        &config.server_bin,
                        &home,
                        url,
                        label,
                        config.seed,
                    )
                    .await?;
                    rows.push(run_one(config, seed, base, &mut op).await?);
                }
                "flow_start" => {
                    let mut op = http_ops::FlowStart::start(
                        &config.server_bin,
                        &home,
                        url,
                        config.seed,
                    )
                    .await?;
                    rows.push(run_one(config, seed, base, &mut op).await?);
                }
                "flow_cancel" => {
                    let mut op = http_ops::FlowCancel::start(
                        &config.server_bin,
                        &home,
                        url,
                        label,
                        config.seed,
                    )
                    .await?;
                    rows.push(run_one(config, seed, base, &mut op).await?);
                }
                _ => unreachable!(),
            }
            Ok::<(), error::BenchError>(())
        }
        .await;
        let _ = std::fs::remove_dir_all(&home);
        result?;
    }
    Ok(())
}

async fn api_read_rows(
    config: &Config,
    label: &str,
    seed: &mut Seed,
    rows: &mut Vec<Measured>,
) -> Result<()> {
    if !api_ops::READS
        .iter()
        .any(|(name, _, _)| config.selected(name))
    {
        return Ok(());
    }
    let home = server::work_dir(&format!("{label}-reads"))?;
    let result = async {
        let mut session =
            api_ops::Session::start(&config.server_bin, &home, config.database_url.as_str(), config.seed)
                .await?;
        for &(name, warmup, samples) in api_ops::READS {
            if !config.selected(name) {
                continue;
            }
            let base = plan(name, warmup, samples, true);
            let mut op = session.read(name)?;
            rows.push(run_one(config, seed, base, &mut op).await?);
        }
        Ok::<(), error::BenchError>(())
    }
    .await;
    let _ = std::fs::remove_dir_all(&home);
    result?;
    Ok(())
}

async fn baseline_rows(
    config: &Config,
    label: &str,
    seed: &mut Seed,
    rows: &mut Vec<Measured>,
) -> Result<()> {
    if config.selected("fdatasync") {
        let mut file = baseline::Fdatasync::open(&config.sync_dir, label)?;
        let base = plan("fdatasync", 200, 5_000, false);
        rows.push(run_one(config, seed, base, &mut file).await?);
    }
    if config.selected("pg_commit") {
        let mut commit = baseline::PgCommit::new(config.database_url.as_str()).await?;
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

fn verify_identity(found: Option<&str>, expected: &str) -> Result<()> {
    if !expected.is_empty() && found == Some(expected) {
        Ok(())
    } else {
        Err(error::BenchError::Prerequisite(String::from(
            "database is not the cluster started by this tool",
        )))
    }
}

fn verify_database_url(actual: &str, expected: &str) -> Result<()> {
    if actual == expected {
        Ok(())
    } else {
        Err(error::BenchError::Prerequisite(String::from(
            "database URL is not the cluster started by this tool",
        )))
    }
}

async fn verify_database_at(
    actual_url: &str,
    expected_url: &str,
    expected_identity: &str,
) -> Result<()> {
    verify_database_url(actual_url, expected_url)?;
    let pool = durable::connect(actual_url).await?;
    let found = sqlx::query_scalar::<_, Option<String>>(&format!(
        "SELECT current_setting('{IDENTITY_SETTING}', true)"
    ))
    .fetch_one(&pool)
    .await?;
    pool.close().await;
    verify_identity(found.as_deref(), expected_identity)
}

async fn verify_database(config: &Config) -> Result<()> {
    let expected_url = std::env::var(URL_ENV).map_err(|_| {
        error::BenchError::Prerequisite(String::from("cluster URL proof is missing"))
    })?;
    let expected_identity = std::env::var(IDENTITY_ENV).map_err(|_| {
        error::BenchError::Prerequisite(String::from("cluster identity proof is missing"))
    })?;
    verify_database_at(&config.database_url, &expected_url, &expected_identity).await
}

async fn run_all(config: &Config, label: &str) -> Result<Vec<Measured>> {
    let mut seed = Seed::new(config.seed);
    let mut rows = Vec::new();
    verify_database(config).await?;
    durable::install(&config.database_url).await?;
    baseline_rows(config, label, &mut seed, &mut rows).await?;
    pure_rows(config, &mut seed, &mut rows).await?;
    service_rows(config, label, &mut seed, &mut rows).await?;
    api_read_rows(config, label, &mut seed, &mut rows).await?;
    durable_rows(config, label, &mut seed, &mut rows).await?;
    Ok(rows)
}

async fn report_run(config: &Config, profile: &str) -> Result<report::Verdict> {
    if cfg!(debug_assertions) {
        return Err(error::BenchError::Prerequisite(String::from(
            "this binary was built without release optimisation; use the bench subcommand",
        )));
    }
    let baseline = match &config.baseline {
        saved_baseline::BaselineMode::Compare(path) => {
            Some(saved_baseline::SavedBaseline::open(path, config, profile)?)
        }
        saved_baseline::BaselineMode::Save(_) | saved_baseline::BaselineMode::None => None,
    };
    durability::require(&durable::connect(&config.database_url).await?).await?;
    let label = format!("lat{}", Uuid::new_v4().simple());
    let load_before = report::MachineLoad::read()?;
    let cpu_before = report::cpu_counters()?;
    let rows = run_all(config, &label).await?;
    let missing = config.missing(&rows);
    if !missing.is_empty() {
        return Err(error::BenchError::Engine(format!(
            "operations were not measured: {}",
            missing.join(", ")
        )));
    }
    let environment = report::Environment {
        load_before,
        load_after: report::MachineLoad::read()?,
        busy_percent: report::busy_percent(cpu_before, report::cpu_counters()?)?,
        cpus: report::cpus()?,
    };
    let mut verdict = report::render(config, profile, &rows, &environment)?;
    let gated = rows.iter().filter(|row| row.plan.gated);
    if let Some(baseline) = baseline {
        for row in gated {
            baseline.compare(row, &mut verdict.misses);
        }
    }
    if let saved_baseline::BaselineMode::Save(path) = &config.baseline
        && verdict.misses.is_empty()
    {
        saved_baseline::SavedBaseline::save(path, config, profile, &rows)?;
    }
    Ok(verdict)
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
    let parsed = split_profile(args)
        .and_then(|(profile, rest)| Ok((profile, config::parse(rest.into_iter(), None)?)));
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

#[cfg(test)]
mod tests {
    use super::{verify_database_at, verify_identity};
    use crate::error::BenchError;

    #[tokio::test]
    async fn foreign_database_url_is_refused_before_connecting() {
        let result = verify_database_at(
            "postgres://scarlett@127.0.0.1:1/foreign",
            "postgres://scarlett@127.0.0.1:2/lab",
            "lab-token",
        )
        .await;
        assert!(
            matches!(result, Err(BenchError::Prerequisite(message)) if message.contains("database URL"))
        );
    }

    #[test]
    fn foreign_database_identity_is_refused() {
        assert!(verify_identity(None, "lab-token").is_err());
        assert!(verify_identity(Some("foreign-token"), "lab-token").is_err());
        assert!(verify_identity(Some("lab-token"), "").is_err());
    }

    #[test]
    fn started_cluster_identity_is_accepted() {
        assert!(verify_identity(Some("lab-token"), "lab-token").is_ok());
    }
}
