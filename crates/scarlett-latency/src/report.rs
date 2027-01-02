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
    if DURABLE.contains(&name) && base.fdatasync.is_some_and(|base| base.1 >= limit_nanos) {
        notes.push("the disk alone cannot meet it: fdatasync p99 reaches the limit");
    }
    if DURABLE.contains(&name) && base.pg_commit.is_some_and(|base| base.1 >= limit_nanos) {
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
    misses: Vec<String>,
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
            misses: Vec::new(),
        };
    }
    let limit_us = config.limit_us(name);
    let limit_nanos = limit_us.saturating_mul(1_000);
    let over = measured.summary.p99 >= limit_nanos;
    let p99 = micros(measured.summary.p99);
    let note = if over {
        attribution(name, limit_nanos, &measured.load1, cpus, base)
    } else {
        String::new()
    };
    let mut text = if over {
        format!("MISS (>= {limit_us} us){note}")
    } else {
        format!("ok (< {limit_us} us)")
    };
    let mut misses = Vec::new();
    if over {
        misses.push(format!(
            "{name} [{profile} {}] p99 {p99} us reaches the {limit_us} us limit{note}",
            config.storage
        ));
    }
    if let Some(limit) = config.median_limits.get(name)
        && measured.summary.p50 >= limit.saturating_mul(1_000)
    {
        let p50 = micros(measured.summary.p50);
        misses.push(format!(
            "{name} [{profile} {}] p50 {p50} us reaches the {limit} us limit",
            config.storage
        ));
        text.push_str(" [p50 limit missed]");
    }
    if DURABLE.contains(&name) && (base.fdatasync.is_none() || base.pg_commit.is_none()) {
        text.push_str(" [baseline not measured]");
        misses.push(format!(
            "{name} [{profile} {}] was measured without its required baselines",
            config.storage
        ));
    }
    Judgement { text, misses }
}

fn line(measured: &Measured, verdict: &str, base: &Baselines) -> String {
    let Summary {
        count,
        p50,
        p95,
        p99,
        max,
        ..
    } = measured.summary;
    format!(
        "{:<18} {:>7} {:>7} {:>11} {:>6} {:>11} {:>11} {:>11} {:>12} {:>12} {:>12} {:>12} {:>12}  {verdict}\n",
        measured.plan.name,
        count,
        measured.plan.warmup,
        CONCURRENCY,
        measured.load1,
        micros(p50),
        micros(p95),
        micros(p99),
        micros(max),
        baseline_micros(base.fdatasync.map(|base| base.0)),
        baseline_micros(base.fdatasync.map(|base| base.1)),
        baseline_micros(base.pg_commit.map(|base| base.0)),
        baseline_micros(base.pg_commit.map(|base| base.1)),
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
        "profile={profile} storage={} seed={} {settings}\ncpus={cpus} cpu_busy_during_run={busy_percent}%\nbefore: {load_before}\nafter:  {load_after}\nresult: {standing}\n{}\n{:<18} {:>7} {:>7} {:>11} {:>6} {:>11} {:>11} {:>11} {:>12} {:>12} {:>12} {:>12} {:>12}  limit on p99\n",
        config.storage,
        config.seed,
        pending(),
        "operation",
        "samples",
        "warmup",
        "concurrency",
        "load1",
        "p50_us",
        "p95_us",
        "p99_us",
        "max_us",
        "fsync_p50",
        "fsync_p99",
        "commit_p50",
        "commit_p99",
    )
}

pub fn render(
    config: &Config,
    profile: &str,
    rows: &[Measured],
    environment: &Environment,
) -> Result<Verdict> {
    if rows.is_empty() {
        return Err(proc_error("no operations were measured"));
    }
    if config
        .only
        .as_ref()
        .is_some_and(|only| !rows.iter().any(|measured| measured.plan.name == only))
    {
        return Err(proc_error("selected operation was not measured"));
    }
    let base = baselines(rows);
    if config.only.is_none() && (base.fdatasync.is_none() || base.pg_commit.is_none()) {
        return Err(proc_error("baseline row is missing"));
    }
    let mut table = header(config, profile, environment);
    let mut misses = Vec::new();
    for measured in rows {
        let Judgement {
            text,
            misses: row_misses,
        } = judge(config, profile, environment.cpus, &base, measured);
        table.push_str(&line(measured, &text, &base));
        misses.extend(row_misses);
    }
    Ok(Verdict { table, misses })
}

fn pending() -> String {
    let waiting = crate::config::PENDING
        .iter()
        .map(|(name, branch)| format!("{name} (waiting for {branch})"))
        .collect::<Vec<_>>()
        .join(", ");
    if waiting.is_empty() {
        String::from("pending: none")
    } else {
        format!("pending: {waiting}")
    }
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
    use crate::config::{Config, parse};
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

    fn config(only: Option<&str>) -> Result<Config> {
        let mut flags = vec![
            String::from("--sync-dir"),
            String::from("/x"),
            String::from("--storage"),
            String::from("disk"),
        ];
        if let Some(only) = only {
            flags.extend([String::from("--only"), String::from(only)]);
        }
        parse(flags.into_iter(), Some(String::from("postgres://u@h/d")))
    }

    fn environment() -> Environment {
        let load = MachineLoad {
            averages: String::from("1.00 1.00 1.00"),
            io_stalled_percent: 0.0,
        };
        Environment {
            load_before: load.clone(),
            load_after: load,
            busy_percent: 3,
            cpus: 32,
        }
    }

    fn verdict(operation: Vec<u64>, disk: Vec<u64>) -> Result<Verdict> {
        let rows = [
            measured("fdatasync", false, disk.clone())?,
            measured("pg_commit", false, disk)?,
            measured("owner_save", true, operation)?,
        ];
        render(&config(None)?, "release", &rows, &environment())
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
    fn a_configured_median_limit_can_fail_with_a_passing_tail_limit() -> Result<()> {
        let args = [
            "--sync-dir",
            "/x",
            "--storage",
            "disk",
            "--only",
            "engine_step",
            "--p50-limit",
            "engine_step=2",
        ]
        .into_iter()
        .map(String::from);
        let config = parse(args, Some("postgres://localhost/latency".into()))?;
        for (sample, expected) in [(1_999, 0), (2_000, 1)] {
            let rows = [measured("engine_step", true, vec![sample; 100])?];
            let result = render(&config, "release", &rows, &environment())?;
            assert_eq!(result.exit_code(), expected);
            if expected == 1 {
                assert_eq!(
                    result.misses,
                    ["engine_step [release disk] p50 2.000 us reaches the 2 us limit"]
                );
            }
        }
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
    fn selected_pure_run_reports_unmeasured_baselines_without_failing() -> Result<()> {
        let rows = vec![measured("engine_step", true, vec![1; 100])?];
        let verdict = render(
            &config(Some("engine_step"))?,
            "release",
            &rows,
            &environment(),
        )?;
        assert!(verdict.table.contains("engine_step"));
        assert!(verdict.table.contains("not measured"));
        assert!(verdict.table.contains("ok (< 1000 us)"));
        assert!(verdict.misses.is_empty());
        Ok(())
    }

    #[test]
    fn selected_durable_run_reports_unmeasured_baselines_and_own_verdict() -> Result<()> {
        let rows = vec![measured("enqueue", true, vec![1; 100])?];
        let verdict = render(&config(Some("enqueue"))?, "release", &rows, &environment())?;
        assert!(verdict.table.contains("enqueue"));
        assert!(verdict.table.contains("not measured"));
        assert!(
            verdict
                .table
                .contains("ok (< 1000 us) [baseline not measured]")
        );
        assert_eq!(verdict.misses.len(), 1);
        assert!(verdict.misses[0].contains("required baselines"));
        Ok(())
    }

    #[test]
    fn selected_durable_run_still_enforces_its_own_limit() -> Result<()> {
        let mut config = config(Some("enqueue"))?;
        config.default_limit_us = 0;
        let rows = vec![measured("enqueue", true, vec![1; 100])?];
        let verdict = render(&config, "release", &rows, &environment())?;
        assert!(verdict.table.contains("MISS (>= 0 us)"));
        assert!(verdict.table.contains("baseline not measured"));
        assert_eq!(verdict.misses.len(), 2);
        Ok(())
    }

    #[test]
    fn complete_run_keeps_normal_gate_verdict() -> Result<()> {
        let rows = vec![
            measured("fdatasync", false, vec![1; 100])?,
            measured("pg_commit", false, vec![1; 100])?,
            measured("enqueue", true, vec![1; 100])?,
        ];
        let verdict = render(&config(None)?, "release", &rows, &environment())?;
        assert!(verdict.table.contains("ok (< 1000 us)"));
        assert!(verdict.misses.is_empty());
        Ok(())
    }

    #[test]
    fn missing_selected_or_baseline_rows_fail_closed() -> Result<()> {
        let selected = config(Some("enqueue"))?;
        let rows = vec![measured("engine_step", true, vec![1; 100])?];
        assert!(render(&selected, "release", &rows, &environment()).is_err());
        assert!(render(&config(None)?, "release", &rows, &environment()).is_err());
        assert!(render(&selected, "release", &[], &environment()).is_err());
        Ok(())
    }

    #[test]
    fn pending_operations_are_named_and_never_selected() -> Result<()> {
        let rows = vec![
            measured("fdatasync", false, vec![1; 100])?,
            measured("pg_commit", false, vec![1; 100])?,
            measured("enqueue", true, vec![1; 100])?,
        ];
        let verdict = render(&config(None)?, "release", &rows, &environment())?;
        assert!(verdict.table.contains("flow_resume (waiting for train/flow-runtime)"));
        assert!(verdict.table.contains("flow_pause (waiting for train/fb05)"));
        assert!(!verdict.table.contains("flow_resume\n"));
        assert!(config(Some("flow_pause")).is_err());
        Ok(())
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
