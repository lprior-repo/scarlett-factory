use std::fmt::Write as _;

use crate::config::Config;
use crate::error::{BenchError, Result};
use crate::sampler::Measured;

pub struct Verdict {
    pub table: String,
    pub misses: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuCounters {
    total: u64,
    idle: u64,
}

pub struct Environment {
    pub load_before: String,
    pub load_after: String,
    pub busy_percent: u64,
    pub cpus: usize,
}

fn micros(nanos: u64) -> String {
    format!("{}.{:03}", nanos / 1_000, nanos % 1_000)
}

fn proc_error(message: &str) -> BenchError {
    BenchError::Engine(String::from(message))
}

pub fn load_average() -> Result<String> {
    let text = std::fs::read_to_string("/proc/loadavg")?;
    Ok(text.split_whitespace().take(3).collect::<Vec<_>>().join(" "))
}

pub fn cpu_counters() -> Result<CpuCounters> {
    let text = std::fs::read_to_string("/proc/stat")?;
    let line = text.lines().next().ok_or_else(|| proc_error("/proc/stat is empty"))?;
    let mut fields = Vec::new();
    for field in line.split_whitespace().skip(1) {
        let value: u64 = field.parse().map_err(|_| proc_error("/proc/stat field is not a number"))?;
        fields.push(value);
    }
    let idle = fields.get(3).ok_or_else(|| proc_error("/proc/stat lacks idle"))?
        + fields.get(4).ok_or_else(|| proc_error("/proc/stat lacks iowait"))?;
    Ok(CpuCounters { total: fields.iter().sum(), idle })
}

pub fn busy_percent(before: CpuCounters, after: CpuCounters) -> Result<u64> {
    let total = after
        .total
        .checked_sub(before.total)
        .filter(|total| *total > 0)
        .ok_or_else(|| proc_error("cpu counters did not advance"))?;
    let idle = after
        .idle
        .checked_sub(before.idle)
        .ok_or_else(|| proc_error("idle counter went backwards"))?;
    let busy = total.saturating_sub(idle);
    Ok(busy * 100 / total)
}

pub fn cpus() -> Result<usize> {
    Ok(std::thread::available_parallelism()?.get())
}

const DURABLE: [&str; 3] = ["enqueue", "owner_save", "full_run"];
const FDATASYNC: &str = "fdatasync";
const PG_COMMIT: &str = "pg_commit";

struct Baselines {
    fdatasync: Option<(u64, u64)>,
    pg_commit: Option<(u64, u64)>,
}

fn baseline_of(rows: &[Measured], name: &str) -> Option<(u64, u64)> {
    rows.iter()
        .find(|measured| measured.plan.name == name)
        .map(|measured| (measured.summary.p50, measured.summary.p99))
}

fn baselines(rows: &[Measured]) -> Baselines {
    Baselines {
        fdatasync: baseline_of(rows, FDATASYNC),
        pg_commit: baseline_of(rows, PG_COMMIT),
    }
}

fn baseline_micros(value: Option<u64>) -> String {
    value.map_or_else(|| String::from("not measured"), micros)
}

fn attribution(name: &str, limit_nanos: u64, load1: &str, cpus: usize, base: &Baselines) -> String {
    let mut notes = Vec::new();
    if DURABLE.contains(&name) && base.fdatasync.is_some_and(|base| base.1 > limit_nanos) {
        notes.push("fdatasync p99 alone exceeds the limit");
    }
    if DURABLE.contains(&name) && base.pg_commit.is_some_and(|base| base.1 > limit_nanos) {
        notes.push("a bare commit p99 exceeds the limit");
    }
    let load = load1.parse::<f64>();
    let cpu_limit = u32::try_from(cpus).map_or(f64::INFINITY, f64::from);
    if matches!(load, Ok(load) if load >= cpu_limit) {
        notes.push("load average at or above cpu count");
    }
    if notes.is_empty() { String::new() } else { format!(" [{}]", notes.join("; ")) }
}

fn row(config: &Config, profile: &str, environment: &Environment, base: &Baselines, measured: &Measured) -> (String, Option<String>) {
    let summary = &measured.summary;
    let name = measured.plan.name;
    let limit_us = config.limit_us(name);
    let limit_nanos = limit_us.saturating_mul(1_000);
    let over = summary.p99 > limit_nanos;
    let durable_baseline_missing = DURABLE.contains(&name)
        && (base.fdatasync.is_none() || base.pg_commit.is_none());
    let verdict = match (measured.plan.gated, over) {
        (false, _) => String::from("baseline"),
        (true, false) => format!("ok (<= {limit_us} us)"),
        (true, true) => format!("MISS (> {limit_us} us)"),
    };
    let note = if durable_baseline_missing {
        String::from(" [baseline not measured]")
    } else if over && measured.plan.gated {
        attribution(name, limit_nanos, &measured.load1, environment.cpus, base)
    } else {
        String::new()
    };
    let line = format!(
        "{:<13} {:<10} {:<7} {:>6} {:>7} {:>10} {:>10} {:>10} {:>10} {:>12} {:>12} {:>12} {:>12}  {}{}",
        name,
        profile,
        config.storage,
        measured.load1,
        summary.count,
        micros(summary.p50),
        micros(summary.p95),
        micros(summary.p99),
        micros(summary.max),
        baseline_micros(base.fdatasync.map(|base| base.0)),
        baseline_micros(base.fdatasync.map(|base| base.1)),
        baseline_micros(base.pg_commit.map(|base| base.0)),
        baseline_micros(base.pg_commit.map(|base| base.1)),
        verdict,
        note
    );
    let miss = (measured.plan.gated && over).then(|| {
        format!("{name} [{} {}] p99 {} us exceeds {limit_us} us{note}", profile, config.storage, micros(summary.p99))
    });
    (line, miss)
}

fn header(config: &Config, profile: &str, environment: &Environment) -> String {
    let mut text = String::new();
    let _ = writeln!(
        text,
        "profile={} storage={} seed={} cpus={} load_before={} load_after={} cpu_busy_during_run={}%",
        profile,
        config.storage,
        config.seed,
        environment.cpus,
        environment.load_before,
        environment.load_after,
        environment.busy_percent
    );
    let _ = writeln!(
        text,
        "{:<13} {:<10} {:<7} {:>6} {:>7} {:>10} {:>10} {:>10} {:>10} {:>12} {:>12} {:>12} {:>12}  {}",
        "operation", "profile", "storage", "load1", "samples", "p50_us", "p95_us", "p99_us", "max_us",
        "fsync_p50", "fsync_p99", "commit_p50", "commit_p99", "limit"
    );
    text
}

pub fn render(config: &Config, profile: &str, rows: &[Measured], environment: &Environment) -> Result<Verdict> {
    let base = baselines(rows);
    let mut table = header(config, profile, environment);
    let mut misses = Vec::new();
    for measured in rows {
        let (line, miss) = row(config, profile, environment, &base, measured);
        table.push_str(&line);
        table.push('\n');
        misses.extend(miss);
    }
    Ok(Verdict { table, misses })
}

pub fn load1() -> Result<String> {
    load_average()?
        .split_whitespace()
        .next()
        .map(String::from)
        .ok_or_else(|| proc_error("/proc/loadavg is empty"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::{CpuCounters, Environment, busy_percent, micros, render};
    use crate::config::Config;
    use crate::sampler::{Measured, Plan};
    use crate::stats::Summary;

    fn config(only: Option<&str>) -> Config {
        Config {
            database_url: String::from("postgres://lab"),
            server_bin: PathBuf::new(),
            sync_dir: PathBuf::new(),
            storage: String::from("tmpfs"),
            seed: 1,
            scale_percent: 100,
            default_limit_us: 1_000,
            limits: BTreeMap::new(),
            only: only.map(String::from),
        }
    }

    fn environment() -> Environment {
        Environment {
            load_before: String::from("0.0"),
            load_after: String::from("0.0"),
            busy_percent: 0,
            cpus: 1,
        }
    }

    fn measured(name: &'static str, gated: bool) -> Measured {
        Measured {
            plan: Plan { name, warmup: 0, samples: 1, gated },
            summary: Summary { count: 1, min: 1, p50: 1, p95: 1, p99: 1, max: 1 },
            load1: String::from("0.0"),
        }
    }

    #[test]
    fn selected_pure_run_reports_unmeasured_baselines_without_failing() {
        let rows = vec![measured("engine_step", true)];
        let verdict = render(&config(Some("engine_step")), "release", &rows, &environment()).unwrap();
        assert!(verdict.table.contains("engine_step"));
        assert!(verdict.table.contains("not measured"));
        assert!(verdict.table.contains("ok (<= 1000 us)"));
        assert!(verdict.misses.is_empty());
    }

    #[test]
    fn selected_durable_run_reports_unmeasured_baselines_and_own_verdict() {
        let rows = vec![measured("enqueue", true)];
        let verdict = render(&config(Some("enqueue")), "release", &rows, &environment()).unwrap();
        assert!(verdict.table.contains("enqueue"));
        assert!(verdict.table.contains("not measured"));
        assert!(verdict.table.contains("ok (<= 1000 us) [baseline not measured]"));
        assert!(verdict.misses.is_empty());
    }

    #[test]
    fn selected_durable_run_still_enforces_its_own_limit() {
        let mut config = config(Some("enqueue"));
        config.default_limit_us = 0;
        let rows = vec![measured("enqueue", true)];
        let verdict = render(&config, "release", &rows, &environment()).unwrap();
        assert!(verdict.table.contains("MISS (> 0 us) [baseline not measured]"));
        assert_eq!(verdict.misses.len(), 1);
    }

    #[test]
    fn complete_run_keeps_normal_gate_verdict() {
        let rows = vec![
            measured("fdatasync", false),
            measured("pg_commit", false),
            measured("enqueue", true),
        ];
        let verdict = render(&config(None), "release", &rows, &environment()).unwrap();
        assert!(verdict.table.contains("ok (<= 1000 us)"));
        assert!(verdict.misses.is_empty());
    }

    #[test]
    fn microseconds_keep_three_decimals() {
        assert_eq!(micros(1_234_567), "1234.567");
        assert_eq!(micros(42), "0.042");
    }

    #[test]
    fn busy_percent_is_one_minus_idle_share() {
        let before = CpuCounters { total: 100, idle: 50 };
        let after = CpuCounters { total: 200, idle: 100 };
        assert_eq!(busy_percent(before, after).ok(), Some(50));
        assert!(busy_percent(after, before).is_err());
    }
}
