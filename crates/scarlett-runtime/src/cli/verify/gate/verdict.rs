use super::{JobOutcome, JobStatus, Policy, Row, Status, Step, Value, json};
use crate::cli::verify::gate_policy::Budget;
use serde::Deserialize;

pub(super) fn diagnostic(step: Step, status: Status) -> &'static str {
    if status == Status::Unavailable {
        return "Verifier unavailable: required tool, isolated environment or execution budget unavailable.";
    }
    match step {
        Step::Format => "Formatting differs from cargo fmt.",
        Step::Check => "Cargo check failed.",
        Step::Clippy => "Clippy rejected warnings, panic paths or undocumented unsafe code.",
        Step::ContractTests => "An acceptance test did not pass. Private test details are withheld.",
        Step::ClauseTests => "Required clause test failed or did not run.",
        Step::RemainingTests => "The remaining nextest suite did not pass.",
        Step::DocTests => "Documentation tests failed.",
        Step::Properties => "A property failed or no matching property ran.",
        Step::Mutants => "Changed-code mutation evidence is incomplete or the score is below 90%.",
        Step::Miri => "Miri found an error or no tests ran.",
        Step::Kani => "Kani did not verify the selected critical harness at its unwind bound.",
        Step::Fuzz => "Fuzzing crashed or did not complete its 60-second smoke run.",
        Step::Benchmarks => "Criterion measurements are missing, over budget or regressed by more than 2%.",
        Step::Semver => "Public API compatibility check failed.",
        Step::Deny => "Dependency source, license or bans policy failed.",
        Step::Audit => "The offline dependency audit did not pass.",
        Step::CleanCheck => "Clean compilation disagreed with the incremental check.",
        Step::CleanTests => "Clean and incremental test evidence must agree with the candidate.",
        Step::MoonCi => "Integration CI did not pass.",
    }
}

pub(super) fn assess(row: &mut Row<'_>, out: &JobOutcome, policy: &Policy) -> Result<(), Status> {
    if out.status != JobStatus::Succeeded || out.exit_code != Some(0) {
        let missing = ["no such command", "command not found", "No such file or directory", "not installed",
            "could not find `", "component is unavailable"].iter().any(|s| out.stderr.contains(s));
        return Err(if !matches!(out.status, JobStatus::Failed { .. }) || missing || matches!(out.exit_code, Some(126 | 127)) {
            Status::Unavailable
        } else { Status::Failed });
    }
    match row.step {
        Step::Properties | Step::ClauseTests => {
            let passed = nextest_count(&out.stderr).ok_or(Status::Failed)?;
            if row.target.is_some() && passed != 1 { return Err(Status::Failed); }
            row.counts = if row.step == Step::Properties { json!({"passed":passed,"cases":1000}) }
                else { json!({"passed":passed}) };
        }
        Step::Mutants => {
            let (caught, missed) = mutation_counts(&out.stdout).ok_or(Status::Failed)?;
            row.counts = json!({"caught":caught,"missed":missed});
            if u128::from(caught) * 10 < u128::from(caught + missed) * 9 { return Err(Status::Failed); }
        }
        Step::Miri => {
            let passed = scarlett_core::verification::complete_harness_runs(&out.stdout)
                .filter(|n| *n > 0).ok_or(Status::Failed)?;
            row.counts = json!({"passed":passed});
        }
        Step::Kani => {
            if !out.stdout.lines().any(|line| line.trim() == "VERIFICATION:- SUCCESSFUL") {
                return Err(Status::Failed);
            }
            row.counts["passed"] = json!(1);
        }
        Step::Fuzz => {
            let seconds = out.stderr.lines().rev().find_map(|line| line.strip_prefix("Done ")
                .and_then(|line| line.split_once(" runs in ")).and_then(|(runs, sec)| {
                    if runs.parse::<u64>().ok()? == 0 { return None; }
                    sec.strip_suffix(" second(s)")?.parse::<u64>().ok()
                })).ok_or(Status::Failed)?;
            row.counts = json!({"seconds":seconds});
            if seconds < 60 || out.duration_millis < 60_000 { return Err(Status::Failed); }
        }
        Step::Benchmarks => {
            let budget = policy.benchmarks.get(row.index).ok_or(Status::Failed)?;
            let readings = measurements(&out.stdout).ok_or(Status::Failed)?;
            row.counts = json!({"p50Ns":readings.0,"p99Ns":readings.1,"allocations":readings.2});
            if !meets(readings, budget) { return Err(Status::Failed); }
        }
        _ => {}
    }
    Ok(())
}

fn nextest_count(stderr: &str) -> Option<u64> {
    let summary = stderr.lines().rev().find(|line| line.trim_start().starts_with("Summary ["))?;
    let (_, counts) = summary.split_once("] ")?;
    let (run, _) = counts.split_once(' ')?;
    let (results, _) = counts.split_once(" passed")?;
    let passed = results.split_ascii_whitespace().next_back()?.parse::<u64>().ok()?;
    (passed > 0 && run.parse::<u64>().ok()? == passed && !counts.contains("flaky")).then_some(passed)
}

fn mutation_counts(stdout: &str) -> Option<(u64, u64)> {
    let (mutants, summary): (Vec<serde::de::IgnoredAny>, Value) = serde_json::from_str(stdout).ok()?;
    let total = u64::try_from(mutants.len()).ok()?;
    let caught = summary["caught"].as_u64()?;
    let missed = summary["missed"].as_u64()?;
    let viable = caught.checked_add(missed)?;
    (viable > 0 && summary["end_time"].is_string() && summary["total_mutants"].as_u64()? == total
        && summary["timeout"].as_u64()? == 0 && summary["success"].as_u64()? == 0
        && viable.checked_add(summary["unviable"].as_u64()?)? == total).then_some((caught, missed))
}

#[derive(Deserialize)]
struct Sample { iters: Vec<f64>, times: Vec<f64> }

fn measurements(stdout: &str) -> Option<(u64, u64, u64)> {
    let (line, data) = stdout.split_once('\n')?;
    let allocations = line.strip_prefix("allocations: ")?.trim().parse().ok()?;
    let Sample { iters, mut times } = serde_json::from_str(data).ok()?;
    let n = times.len();
    if !(100..=10_000).contains(&n) || n != iters.len() { return None; }
    for (time, count) in times.iter_mut().zip(iters) {
        if count < 1.0 || count.fract() != 0.0 || *time <= 0.0 || *time >= u64::MAX as f64 { return None; }
        *time /= count;
    }
    times.sort_unstable_by(f64::total_cmp);
    let quantile = |pct: usize| times.get((n * pct).div_ceil(100) - 1).map(|t| t.ceil() as u64);
    Some((quantile(50)?, quantile(99)?, allocations))
}

fn meets((p50, p99, allocations): (u64, u64, u64), b: &Budget) -> bool {
    p50 <= b.p50_ns.get() && p99 <= b.p99_ns.get() && allocations <= b.allocations
        && u128::from(p50) * 100 <= u128::from(b.baseline_p50_ns.get()) * 102
        && u128::from(p99) * 100 <= u128::from(b.baseline_p99_ns.get()) * 102
}

pub(super) fn same_tests(left: &str, right: &str) -> bool {
    fn names(stdout: &str) -> Vec<&str> {
        let mut list: Vec<_> = stdout.lines().filter_map(|line| line.trim().strip_prefix("test ")?
            .strip_suffix(" ... ok")).collect();
        list.sort_unstable();
        list
    }
    names(left) == names(right)
}
