use std::fmt;

use crate::config::Config;
use crate::durability::REQUIRED;
use crate::error::{BenchError, Result};
use crate::sampler::{CONCURRENCY, Measured};
use crate::stats::Summary;

const QUIET_CPU_SHARE: f64 = 0.25;
const QUIET_IO_STALL_PERCENT: f64 = 5.0;

pub struct Verdict {
    pub table: String,
    pub misses: Vec<String>,
}

impl Verdict {
    pub fn exit_code(&self) -> u8 {
        u8::from(!self.misses.is_empty())
    }
}

#[derive(Debug, Clone)]
pub struct MachineLoad {
    averages: String,
    io_stalled_percent: f64,
}

impl MachineLoad {
    pub fn read() -> Result<Self> {
        let pressure = std::fs::read_to_string("/proc/pressure/io")?;
        let io_stalled_percent = pressure
            .split_whitespace()
            .find_map(|field| field.strip_prefix("avg10="))
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| proc_error("/proc/pressure/io lacks avg10"))?;
        Ok(Self {
            averages: load_average()?,
            io_stalled_percent,
        })
    }

    fn quiet(&self, cpus: usize) -> bool {
        let load = self
            .averages
            .split_whitespace()
            .next()
            .and_then(|load| load.parse::<f64>().ok());
        let share = u32::try_from(cpus).map_or(f64::INFINITY, f64::from) * QUIET_CPU_SHARE;
        load.is_some_and(|load| load < share) && self.io_stalled_percent < QUIET_IO_STALL_PERCENT
    }
}

impl fmt::Display for MachineLoad {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "load {} io_stalled {}%",
            self.averages, self.io_stalled_percent
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuCounters {
    total: u64,
    idle: u64,
}

pub struct Environment {
    pub load_before: MachineLoad,
    pub load_after: MachineLoad,
    pub busy_percent: u64,
    pub cpus: usize,
}

fn micros(nanos: u64) -> String {
    format!("{}.{:03}", nanos / 1_000, nanos % 1_000)
}

fn proc_error(message: &str) -> BenchError {
    BenchError::Engine(String::from(message))
}

fn load_average() -> Result<String> {
    let text = std::fs::read_to_string("/proc/loadavg")?;
    Ok(text
        .split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" "))
}

pub fn cpu_counters() -> Result<CpuCounters> {
    let text = std::fs::read_to_string("/proc/stat")?;
    let line = text
        .lines()
        .next()
        .ok_or_else(|| proc_error("/proc/stat is empty"))?;
    let mut fields = Vec::new();
    for field in line.split_whitespace().skip(1) {
        let value: u64 = field
            .parse()
            .map_err(|_| proc_error("/proc/stat field is not a number"))?;
        fields.push(value);
    }
    let idle = fields
        .get(3)
        .ok_or_else(|| proc_error("/proc/stat lacks idle"))?
        + fields
            .get(4)
            .ok_or_else(|| proc_error("/proc/stat lacks iowait"))?;
    Ok(CpuCounters {
        total: fields.iter().sum(),
        idle,
    })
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
    fdatasync_p99: u64,
    pg_commit_p99: u64,
}

fn p99_of(rows: &[Measured], name: &str) -> Result<u64> {
    rows.iter()
        .find(|measured| measured.plan.name == name)
        .map(|measured| measured.summary.p99)
        .ok_or_else(|| proc_error("baseline row is missing"))
}

fn baselines(rows: &[Measured]) -> Result<Baselines> {
    Ok(Baselines {
        fdatasync_p99: p99_of(rows, FDATASYNC)?,
        pg_commit_p99: p99_of(rows, PG_COMMIT)?,
    })
}

fn attribution(name: &str, limit_nanos: u64, load1: &str, cpus: usize, base: &Baselines) -> String {
    let mut notes = Vec::new();
    if DURABLE.contains(&name) && base.fdatasync_p99 >= limit_nanos {
        notes.push("the disk alone cannot meet it: fdatasync p99 reaches the limit");
    }
    if DURABLE.contains(&name) && base.pg_commit_p99 >= limit_nanos {
        notes.push("a bare commit p99 reaches it too");
    }
    let load = load1.parse::<f64>();
    let cpu_limit = u32::try_from(cpus).map_or(f64::INFINITY, f64::from);
    if matches!(load, Ok(load) if load >= cpu_limit) {
        notes.push("load average at or above cpu count");
    }
    if notes.is_empty() {
        String::new()
    } else {
        format!(" [{}]", notes.join("; "))
    }
}

struct Judgement {
    text: String,
    miss: Option<String>,
}

fn judge(
    config: &Config,
    profile: &str,
    cpus: usize,
    base: &Baselines,
    measured: &Measured,
) -> Judgement {
    let name = measured.plan.name;
    if !measured.plan.gated {
        return Judgement {
            text: String::from("not gated"),
            miss: None,
        };
    }
    let limit_us = config.limit_us(name);
    let limit_nanos = limit_us.saturating_mul(1_000);
    if measured.summary.p99 < limit_nanos {
        return Judgement {
            text: format!("ok (< {limit_us} us)"),
            miss: None,
        };
    }
    let note = attribution(name, limit_nanos, &measured.load1, cpus, base);
    let p99 = micros(measured.summary.p99);
    Judgement {
        text: format!("MISS (>= {limit_us} us){note}"),
        miss: Some(format!(
            "{name} [{profile} {}] p99 {p99} us reaches the {limit_us} us limit{note}",
            config.storage
        )),
    }
}

fn line(measured: &Measured, verdict: &str) -> String {
    let Summary {
        count,
        p50,
        p95,
        p99,
        max,
        ..
    } = measured.summary;
    format!(
        "{:<12} {:>7} {:>7} {:>11} {:>6} {:>11} {:>11} {:>11} {:>12}  {verdict}\n",
        measured.plan.name,
        count,
        measured.plan.warmup,
        CONCURRENCY,
        measured.load1,
        micros(p50),
        micros(p95),
        micros(p99),
        micros(max),
    )
}

fn header(config: &Config, profile: &str, environment: &Environment) -> String {
    let Environment {
        load_before,
        load_after,
        busy_percent,
        cpus,
    } = environment;
    let standing = if load_before.quiet(*cpus) && load_after.quiet(*cpus) {
        "quiet machine"
    } else {
        "PROVISIONAL: the machine was busy"
    };
    let settings = REQUIRED
        .map(|(name, value)| format!("{name}={value}"))
        .join(" ");
    format!(
        "profile={profile} storage={} seed={} {settings}\ncpus={cpus} cpu_busy_during_run={busy_percent}%\nbefore: {load_before}\nafter:  {load_after}\nresult: {standing}\n{:<12} {:>7} {:>7} {:>11} {:>6} {:>11} {:>11} {:>11} {:>12}  limit on p99\n",
        config.storage,
        config.seed,
        "operation",
        "samples",
        "warmup",
        "concurrency",
        "load1",
        "p50_us",
        "p95_us",
        "p99_us",
        "max_us",
    )
}

pub fn render(
    config: &Config,
    profile: &str,
    rows: &[Measured],
    environment: &Environment,
) -> Result<Verdict> {
    let base = baselines(rows)?;
    let mut table = header(config, profile, environment);
    let mut misses = Vec::new();
    for measured in rows {
        let Judgement { text, miss } = judge(config, profile, environment.cpus, &base, measured);
        table.push_str(&line(measured, &text));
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
    use super::{CpuCounters, Environment, MachineLoad, Verdict, busy_percent, micros, render};
    use crate::config::parse;
    use crate::error::{BenchError, Result};
    use crate::sampler::{Measured, Plan};
    use crate::stats::summarize;

    const MILLISECOND: u64 = 1_000_000;

    fn measured(name: &'static str, gated: bool, nanos: Vec<u64>) -> Result<Measured> {
        let summary =
            summarize(nanos).ok_or_else(|| BenchError::Engine(String::from("no samples")))?;
        let plan = Plan {
            name,
            warmup: 10,
            samples: summary.count,
            gated,
        };
        Ok(Measured {
            plan,
            summary,
            load1: String::from("1.00"),
        })
    }

    fn fast_with_slow_tail(slow: usize, tail: u64) -> Vec<u64> {
        let mut nanos = vec![10_000; 100 - slow];
        nanos.extend(vec![tail; slow]);
        nanos
    }

    fn verdict(operation: Vec<u64>, disk: Vec<u64>) -> Result<Verdict> {
        let flags = ["--sync-dir", "/x", "--storage", "disk"].map(String::from);
        let config = parse(flags.into_iter(), Some(String::from("postgres://u@h/d")))?;
        let load = MachineLoad {
            averages: String::from("1.00 1.00 1.00"),
            io_stalled_percent: 0.0,
        };
        let environment = Environment {
            load_before: load.clone(),
            load_after: load,
            busy_percent: 3,
            cpus: 32,
        };
        let rows = [
            measured("fdatasync", false, disk.clone())?,
            measured("pg_commit", false, disk)?,
            measured("owner_save", true, operation)?,
        ];
        render(&config, "release", &rows, &environment)
    }

    #[test]
    fn fast_samples_pass_even_with_one_slow_outlier_in_a_hundred() -> Result<()> {
        let verdict = verdict(fast_with_slow_tail(1, 50 * MILLISECOND), vec![1_000; 100])?;
        assert_eq!(verdict.misses, Vec::<String>::new());
        assert_eq!(verdict.exit_code(), 0);
        Ok(())
    }

    #[test]
    fn slow_samples_fail_and_name_the_operation() -> Result<()> {
        let verdict = verdict(fast_with_slow_tail(2, 2 * MILLISECOND), vec![1_000; 100])?;
        assert_eq!(
            verdict.misses,
            ["owner_save [release disk] p99 2000.000 us reaches the 1000 us limit"]
        );
        assert_eq!(verdict.exit_code(), 1);
        Ok(())
    }

    #[test]
    fn a_p99_of_exactly_the_limit_fails_and_one_nanosecond_less_passes() -> Result<()> {
        assert_eq!(
            verdict(vec![MILLISECOND; 100], vec![1_000; 100])?.exit_code(),
            1
        );
        assert_eq!(
            verdict(vec![MILLISECOND - 1; 100], vec![1_000; 100])?.exit_code(),
            0
        );
        Ok(())
    }

    #[test]
    fn a_disk_slower_than_the_limit_is_named_but_does_not_excuse_the_miss() -> Result<()> {
        let verdict = verdict(vec![9 * MILLISECOND; 100], vec![8 * MILLISECOND; 100])?;
        assert!(
            verdict
                .misses
                .iter()
                .any(|miss| miss.contains("fdatasync p99"))
        );
        assert_eq!(verdict.exit_code(), 1);
        Ok(())
    }

    #[test]
    fn a_busy_cpu_or_a_stalled_disk_is_not_a_quiet_machine() {
        let load = |averages: &str, io_stalled_percent| MachineLoad {
            averages: String::from(averages),
            io_stalled_percent,
        };
        assert!(load("2.0 9 9", 0.5).quiet(32));
        assert!(!load("8.0 9 9", 0.5).quiet(32));
        assert!(!load("2.0 9 9", 40.0).quiet(32));
    }

    #[test]
    fn microseconds_keep_three_decimals() {
        assert_eq!(micros(1_234_567), "1234.567");
        assert_eq!(micros(42), "0.042");
    }

    #[test]
    fn busy_percent_is_one_minus_idle_share() {
        let before = CpuCounters {
            total: 100,
            idle: 50,
        };
        let after = CpuCounters {
            total: 200,
            idle: 100,
        };
        assert_eq!(busy_percent(before, after).ok(), Some(50));
        assert!(busy_percent(after, before).is_err());
    }
}
