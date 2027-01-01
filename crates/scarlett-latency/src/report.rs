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

fn row(config: &Config, measured: &Measured) -> (String, Option<String>) {
    let summary = &measured.summary;
    let name = measured.plan.name;
    let limit_us = config.limit_us(name);
    let over = summary.p99 > limit_us.saturating_mul(1_000);
    let verdict = match (measured.plan.gated, over) {
        (false, _) => String::from("baseline"),
        (true, false) => format!("ok (<= {limit_us} us)"),
        (true, true) => format!("MISS (> {limit_us} us)"),
    };
    let line = format!(
        "{:<13} {:<8} {:>7} {:>10} {:>10} {:>10} {:>10} {:>10}  {}",
        name,
        config.storage,
        summary.count,
        micros(summary.p50),
        micros(summary.p95),
        micros(summary.p99),
        micros(summary.max),
        micros(summary.min),
        verdict
    );
    let miss = (measured.plan.gated && over)
        .then(|| format!("{name} p99 {} us exceeds {limit_us} us", micros(summary.p99)));
    (line, miss)
}

fn header(config: &Config, environment: &Environment) -> String {
    let mut text = String::new();
    let _ = writeln!(
        text,
        "storage={} seed={} cpus={} load_before={} load_after={} cpu_busy_during_run={}%",
        config.storage,
        config.seed,
        environment.cpus,
        environment.load_before,
        environment.load_after,
        environment.busy_percent
    );
    let _ = writeln!(
        text,
        "{:<13} {:<8} {:>7} {:>10} {:>10} {:>10} {:>10} {:>10}  {}",
        "operation", "storage", "samples", "p50_us", "p95_us", "p99_us", "max_us", "min_us", "limit"
    );
    text
}

pub fn render(config: &Config, rows: &[Measured], environment: &Environment) -> Verdict {
    let mut table = header(config, environment);
    let mut misses = Vec::new();
    for measured in rows {
        let (line, miss) = row(config, measured);
        table.push_str(&line);
        table.push('\n');
        misses.extend(miss);
    }
    Verdict { table, misses }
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
