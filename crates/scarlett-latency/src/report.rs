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
    fdatasync: (u64, u64),
    pg_commit: (u64, u64),
}

fn baseline_of(rows: &[Measured], name: &str) -> Result<(u64, u64)> {
    rows.iter()
        .find(|measured| measured.plan.name == name)
        .map(|measured| (measured.summary.p50, measured.summary.p99))
        .ok_or_else(|| proc_error("baseline row is missing"))
}

fn baselines(rows: &[Measured]) -> Result<Baselines> {
    Ok(Baselines {
        fdatasync: baseline_of(rows, FDATASYNC)?,
        pg_commit: baseline_of(rows, PG_COMMIT)?,
    })
}

fn attribution(name: &str, limit_nanos: u64, load1: &str, cpus: usize, base: &Baselines) -> String {
    let mut notes = Vec::new();
    if DURABLE.contains(&name) && base.fdatasync.1 > limit_nanos {
        notes.push("fdatasync p99 alone exceeds the limit");
    }
    if DURABLE.contains(&name) && base.pg_commit.1 > limit_nanos {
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
    let verdict = match (measured.plan.gated, over) {
        (false, _) => String::from("baseline"),
        (true, false) => format!("ok (<= {limit_us} us)"),
        (true, true) => format!("MISS (> {limit_us} us)"),
    };
    let note = if over && measured.plan.gated {
        attribution(name, limit_nanos, &measured.load1, environment.cpus, base)
    } else {
        String::new()
    };
    let line = format!(
        "{:<13} {:<10} {:<7} {:>6} {:>7} {:>10} {:>10} {:>10} {:>10} {:>10} {:>10} {:>10} {:>10}  {}{}",
        name,
        profile,
        config.storage,
        measured.load1,
        summary.count,
        micros(summary.p50),
        micros(summary.p95),
        micros(summary.p99),
        micros(summary.max),
        micros(base.fdatasync.0),
        micros(base.fdatasync.1),
        micros(base.pg_commit.0),
        micros(base.pg_commit.1),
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
        "{:<13} {:<10} {:<7} {:>6} {:>7} {:>10} {:>10} {:>10} {:>10} {:>10} {:>10} {:>10} {:>10}  {}",
        "operation", "profile", "storage", "load1", "samples", "p50_us", "p95_us", "p99_us", "max_us",
        "fsync_p50", "fsync_p99", "commit_p50", "commit_p99", "limit"
    );
    text
}

pub fn render(config: &Config, profile: &str, rows: &[Measured], environment: &Environment) -> Result<Verdict> {
    let base = baselines(rows)?;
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
    use super::{CpuCounters, busy_percent, micros};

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
