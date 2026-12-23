//! Fail-closed evidence gate for existing trial artifacts; never performs a rollout.
//!
//! Offline mode binds `rollback_trial` to the exact dispatch reports it compared,
//! validates paired environment identities, kernel correctness, and supplied cohort
//! measurements, and rejects missing or regressed evidence. Live mode is explicitly
//! denied: the current trial producers emit offline evidence only. A passing result
//! is evidence only, never rollout authorization.
//!
//! Run: `cargo run -p scarlett-core --example promotion_gate -- --mode offline \
//!   --rollback ROLLBACK.json --baseline-dispatch BASE.json --shadow-dispatch SHADOW.json \
//!   --baseline-environment BASE-ENV.json --shadow-environment SHADOW-ENV.json \
//!   --baseline-kernel BASE-KERNEL.json --shadow-kernel SHADOW-KERNEL.json \
//!   --baseline-cohort BASE-COHORT.json --shadow-cohort SHADOW-COHORT.json`

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    process::ExitCode,
};

const SCHEMA: &str = "scarlett.promotion-gate.v1";
const MAX_ARTIFACT_BYTES: u64 = 16 * 1024 * 1024;
const USAGE: &str = "usage: promotion_gate --mode offline|live [--rollback FILE --baseline-dispatch FILE --shadow-dispatch FILE --baseline-environment FILE --shadow-environment FILE --baseline-kernel FILE --shadow-kernel FILE --baseline-cohort FILE --shadow-cohort FILE]";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Offline,
    Live,
}

struct Args {
    mode: Mode,
    rollback: Option<PathBuf>,
    baseline_dispatch: Option<PathBuf>,
    shadow_dispatch: Option<PathBuf>,
    baseline_environment: Option<PathBuf>,
    shadow_environment: Option<PathBuf>,
    baseline_kernel: Option<PathBuf>,
    shadow_kernel: Option<PathBuf>,
    baseline_cohort: Option<PathBuf>,
    shadow_cohort: Option<PathBuf>,
}

struct Artifact {
    value: Value,
    sha256: String,
}

fn parse_args() -> Result<Args, String> {
    let mut mode = None;
    let mut rollback = None;
    let mut baseline_dispatch = None;
    let mut shadow_dispatch = None;
    let mut baseline_environment = None;
    let mut shadow_environment = None;
    let mut baseline_kernel = None;
    let mut shadow_kernel = None;
    let mut baseline_cohort = None;
    let mut shadow_cohort = None;
    let mut args = env::args_os().skip(1);
    while let Some(option) = args.next() {
        let option = option
            .into_string()
            .map_err(|_| "arguments must be valid UTF-8".to_owned())?;
        if option == "--help" || option == "-h" {
            return Err(USAGE.to_owned());
        }
        let slot = match option.as_str() {
            "--mode" => &mut mode,
            "--rollback" => &mut rollback,
            "--baseline-dispatch" => &mut baseline_dispatch,
            "--shadow-dispatch" => &mut shadow_dispatch,
            "--baseline-environment" => &mut baseline_environment,
            "--shadow-environment" => &mut shadow_environment,
            "--baseline-kernel" => &mut baseline_kernel,
            "--shadow-kernel" => &mut shadow_kernel,
            "--baseline-cohort" => &mut baseline_cohort,
            "--shadow-cohort" => &mut shadow_cohort,
            _ => return Err(format!("unknown option {option:?}")),
        };
        if slot.is_some() {
            return Err(format!("option {option} was supplied more than once"));
        }
        let raw = args
            .next()
            .ok_or_else(|| format!("missing value for {option}"))?;
        if option == "--mode" {
            let value = raw
                .into_string()
                .map_err(|_| "--mode must be valid UTF-8".to_owned())?;
            *slot = Some(PathBuf::from(value));
        } else {
            *slot = Some(PathBuf::from(raw));
        }
    }
    let mode_value = mode.ok_or_else(|| "missing required --mode".to_owned())?;
    let mode = match mode_value.to_str() {
        Some("offline") => Mode::Offline,
        Some("live") => Mode::Live,
        _ => return Err("--mode must be `offline` or `live`".to_owned()),
    };
    let parsed = Args {
        mode,
        rollback,
        baseline_dispatch,
        shadow_dispatch,
        baseline_environment,
        shadow_environment,
        baseline_kernel,
        shadow_kernel,
        baseline_cohort,
        shadow_cohort,
    };
    if mode == Mode::Offline
        && [
            &parsed.rollback,
            &parsed.baseline_dispatch,
            &parsed.shadow_dispatch,
            &parsed.baseline_environment,
            &parsed.shadow_environment,
            &parsed.baseline_kernel,
            &parsed.shadow_kernel,
            &parsed.baseline_cohort,
            &parsed.shadow_cohort,
        ]
        .iter()
        .any(|path| path.is_none())
    {
        return Err(format!(
            "offline mode requires all nine artifact paths; {USAGE}"
        ));
    }
    if mode == Mode::Live
        && [
            &parsed.rollback,
            &parsed.baseline_dispatch,
            &parsed.shadow_dispatch,
            &parsed.baseline_environment,
            &parsed.shadow_environment,
            &parsed.baseline_kernel,
            &parsed.shadow_kernel,
            &parsed.baseline_cohort,
            &parsed.shadow_cohort,
        ]
        .iter()
        .any(|path| path.is_some())
    {
        return Err("live mode does not accept offline trial artifacts".to_owned());
    }
    Ok(parsed)
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(error) if error == USAGE => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("promotion_gate: {error}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    if args.mode == Mode::Live {
        println!("{}", live_denial_report());
        return ExitCode::FAILURE;
    }
    let report = evaluate_offline(&args);
    let passed = report["passed"].as_bool() == Some(true);
    println!("{report}");
    if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn live_denial_report() -> Value {
    json!({
        "schema": SCHEMA,
        "mode": "live",
        "passed": false,
        "decision": "blocked_live_evidence_unavailable",
        "rollout_authorized": false,
        "evidence": [{
            "check": "live_provenance",
            "passed": false,
            "reason": "available rollback, environment, dispatch, kernel, and cohort trial producers emit offline evidence only"
        }]
    })
}

fn evaluate_offline(args: &Args) -> Value {
    let mut evidence = Vec::new();
    let rollback = load(args.rollback.as_deref(), "rollback_trial", &mut evidence);
    let baseline_dispatch = load(
        args.baseline_dispatch.as_deref(),
        "baseline_dispatch_trial",
        &mut evidence,
    );
    let shadow_dispatch = load(
        args.shadow_dispatch.as_deref(),
        "shadow_dispatch_trial",
        &mut evidence,
    );
    let baseline_environment = load(
        args.baseline_environment.as_deref(),
        "baseline_trial_environment",
        &mut evidence,
    );
    let shadow_environment = load(
        args.shadow_environment.as_deref(),
        "shadow_trial_environment",
        &mut evidence,
    );
    let baseline_kernel = load(
        args.baseline_kernel.as_deref(),
        "baseline_kernel_trial",
        &mut evidence,
    );
    let shadow_kernel = load(
        args.shadow_kernel.as_deref(),
        "shadow_kernel_trial",
        &mut evidence,
    );
    let baseline_cohort = load(
        args.baseline_cohort.as_deref(),
        "baseline_cohort_trial",
        &mut evidence,
    );
    let shadow_cohort = load(
        args.shadow_cohort.as_deref(),
        "shadow_cohort_trial",
        &mut evidence,
    );
    if let (Some(rollback), Some(base), Some(shadow)) =
        (&rollback, &baseline_dispatch, &shadow_dispatch)
    {
        record(
            &mut evidence,
            "rollback_and_dispatch_binding",
            validate_rollback(&rollback.value, &base.sha256, &shadow.sha256),
        );
        record(
            &mut evidence,
            "dispatch_correctness_and_measurements",
            compare_dispatch(&base.value, &shadow.value),
        );
    }
    if let (Some(base), Some(shadow)) = (&baseline_environment, &shadow_environment) {
        record(
            &mut evidence,
            "trial_identity",
            compare_environments(&base.value, &shadow.value),
        );
    }
    if let (Some(base), Some(shadow), Some(base_env), Some(shadow_env)) = (
        &baseline_kernel,
        &shadow_kernel,
        &baseline_environment,
        &shadow_environment,
    ) {
        record(
            &mut evidence,
            "kernel_correctness_and_measurements",
            compare_kernel(
                &base.value,
                &shadow.value,
                &base_env.value,
                &shadow_env.value,
            ),
        );
    }
    if let (Some(base), Some(shadow)) = (&baseline_cohort, &shadow_cohort) {
        record(
            &mut evidence,
            "cohort_measurements",
            compare_cohorts(&base.value, &shadow.value),
        );
    }
    let passed = evidence
        .iter()
        .all(|item| item["passed"].as_bool() == Some(true));
    json!({
        "schema": SCHEMA,
        "mode": "offline",
        "passed": passed,
        "decision": if passed { "offline_evidence_passed_no_rollout" } else { "blocked_missing_or_regressed_evidence" },
        "rollout_authorized": false,
        "evidence": evidence
    })
}

fn load(path: Option<&Path>, label: &'static str, evidence: &mut Vec<Value>) -> Option<Artifact> {
    let result = path
        .ok_or_else(|| "required artifact path missing".to_owned())
        .and_then(read_artifact);
    match result {
        Ok(artifact) => {
            evidence.push(json!({"check": format!("{label}_read"), "passed": true, "sha256": artifact.sha256}));
            Some(artifact)
        }
        Err(error) => {
            evidence
                .push(json!({"check": format!("{label}_read"), "passed": false, "reason": error}));
            None
        }
    }
}

fn read_artifact(path: &Path) -> Result<Artifact, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|_| "artifact could not be opened".to_owned())?
        .take(MAX_ARTIFACT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "artifact could not be read".to_owned())?;
    if bytes.len() as u64 > MAX_ARTIFACT_BYTES {
        return Err("artifact exceeds 16 MiB limit".to_owned());
    }
    let value =
        serde_json::from_slice(&bytes).map_err(|_| "artifact is not valid JSON".to_owned())?;
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    Ok(Artifact { value, sha256 })
}

fn record(evidence: &mut Vec<Value>, check: &'static str, result: Result<Value, String>) {
    match result {
        Ok(detail) => evidence.push(json!({"check": check, "passed": true, "detail": detail})),
        Err(reason) => evidence.push(json!({"check": check, "passed": false, "reason": reason})),
    }
}

fn validate_rollback(
    envelope: &Value,
    baseline_sha: &str,
    shadow_sha: &str,
) -> Result<Value, String> {
    let rollback = envelope
        .get("evidence")
        .ok_or_else(|| "rollback report lacks its retained evidence envelope".to_owned())?;
    let payload = serde_json::to_vec(rollback)
        .map_err(|_| "rollback evidence cannot be serialized".to_owned())?;
    if envelope["evidence_sha256"].as_str() != Some(sha256(&payload).as_str()) {
        return Err("rollback evidence digest is missing or invalid".to_owned());
    }
    if rollback["schema"].as_str() != Some("scarlett.rollback-trial.v1")
        || rollback["mode"].as_str() != Some("rehearsal")
        || rollback["scope"].as_str()
            != Some("offline aggregate comparison and injected lease rehearsal")
        || rollback["release_authorized"].as_bool() != Some(false)
    {
        return Err(
            "rollback report has missing/unknown schema, mode, scope, or claims rollout authority"
                .to_owned(),
        );
    }
    if rollback["baseline_sha256"].as_str() != Some(baseline_sha)
        || rollback["shadow_sha256"].as_str() != Some(shadow_sha)
    {
        return Err("rollback report hashes do not bind the supplied dispatch reports".to_owned());
    }
    if rollback["shadow_matches"].as_bool() != Some(true) {
        return Err(
            "rollback comparison reports candidate mismatch or lacks a passing verdict".to_owned(),
        );
    }
    let trials = rollback["trials"]
        .as_array()
        .ok_or_else(|| "rollback report lacks rehearsal evidence".to_owned())?;
    let expected = [
        ("correctness", Some(false), Some(80_u64)),
        ("cost", Some(true), Some(101_u64)),
        ("unknown_cost", Some(true), None),
    ];
    if trials.len() != expected.len() {
        return Err("rollback report has incomplete injected rollback trials".to_owned());
    }
    for (trial, (reason, correctness, observed_cost)) in trials.iter().zip(expected) {
        let metrics = &trial["observed"];
        let epochs_valid = trial["epochs"].as_array().is_some_and(|epochs| {
            match (
                epochs.first().and_then(Value::as_u64),
                epochs.get(1).and_then(Value::as_u64),
                epochs.get(2).and_then(Value::as_u64),
            ) {
                (Some(old), Some(candidate), Some(restored)) => {
                    old > 0 && candidate > old && restored > candidate
                }
                _ => false,
            }
        });
        if trial["injected"].as_str() != Some(reason)
            || trial["restored"].as_str() != Some("incumbent")
            || trial["pending"].as_u64() != Some(0)
            || !epochs_valid
            || metrics["correctness_passed"].as_bool() != correctness
            || metrics["observed_cost_units"].as_u64() != observed_cost
            || metrics["cost_ceiling_units"].as_u64() != Some(100)
        {
            return Err(format!(
                "rollback rehearsal {reason} is missing, inconsistent, or failed"
            ));
        }
    }
    Ok(json!({
        "baseline_sha256": baseline_sha,
        "shadow_sha256": shadow_sha,
        "rollback_cases": expected.map(|(reason, _, _)| reason),
        "mode": "rehearsal",
        "live_authorization": false,
    }))
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn compare_environments(baseline: &Value, shadow: &Value) -> Result<Value, String> {
    let base_digest = baseline["environment_digest"]
        .as_str()
        .filter(|s| is_sha256(s))
        .ok_or_else(|| "baseline environment digest missing or malformed".to_owned())?;
    let shadow_digest = shadow["environment_digest"]
        .as_str()
        .filter(|s| is_sha256(s))
        .ok_or_else(|| "shadow environment digest missing or malformed".to_owned())?;
    let base_commit = baseline["trial"]["commit"]
        .as_str()
        .filter(|value| {
            (7..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .ok_or_else(|| "baseline commit identity missing or malformed".to_owned())?;
    let shadow_commit = shadow["trial"]["commit"]
        .as_str()
        .filter(|value| {
            (7..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .ok_or_else(|| "shadow commit identity missing or malformed".to_owned())?;
    if base_commit.eq_ignore_ascii_case(shadow_commit) {
        return Err("baseline and shadow trial commits are identical".to_owned());
    }
    for (label, report) in [("baseline", baseline), ("shadow", shadow)] {
        let trial = report
            .get("trial")
            .ok_or_else(|| format!("{label} trial identity missing"))?;
        required_u64(trial, "seed")?;
        if trial["profile"]
            .as_str()
            .is_none_or(|value| value.is_empty() || value == "unknown")
        {
            return Err(format!("{label} profile identity missing"));
        }
        if trial["cache_warmth"]
            .as_str()
            .is_none_or(|value| !matches!(value, "cold" | "warm"))
        {
            return Err(format!("{label} cache identity missing or malformed"));
        }
        if trial["db_placement"]
            .as_str()
            .is_none_or(|value| !matches!(value, "local" | "remote" | "ephemeral"))
        {
            return Err(format!("{label} database placement missing or malformed"));
        }
        let machine = report
            .get("machine")
            .ok_or_else(|| format!("{label} machine identity missing"))?;
        for key in ["os", "arch", "kernel", "cpu_model"] {
            if machine
                .get(key)
                .and_then(Value::as_str)
                .is_none_or(|value| value.is_empty() || value == "unknown")
            {
                return Err(format!(
                    "{label} machine identity missing or unknown at {key}"
                ));
            }
        }
        validate_cpu_quota(machine, label)?;
        validate_memory_limit(machine, label)?;
        let toolchain = report
            .get("toolchain")
            .ok_or_else(|| format!("{label} toolchain identity missing"))?;
        for key in ["cargo", "rustc"] {
            if toolchain
                .get(key)
                .and_then(Value::as_str)
                .is_none_or(|value| value.is_empty() || value == "unknown")
            {
                return Err(format!(
                    "{label} toolchain identity missing or unknown at {key}"
                ));
            }
        }
    }
    for key in ["seed", "profile", "cache_warmth", "db_placement"] {
        if baseline["trial"][key] != shadow["trial"][key] {
            return Err(format!("paired trial identity differs at {key}"));
        }
    }
    if baseline["machine"] != shadow["machine"] || baseline["toolchain"] != shadow["toolchain"] {
        return Err("paired machine or toolchain identity differs".to_owned());
    }
    let computed_base = environment_digest(baseline)?;
    let computed_shadow = environment_digest(shadow)?;
    if base_digest != computed_base || shadow_digest != computed_shadow {
        return Err("environment digest does not match identity payload".to_owned());
    }
    Ok(
        json!({"baseline_commit": base_commit, "shadow_commit": shadow_commit, "baseline_environment_digest": base_digest, "shadow_environment_digest": shadow_digest, "paired_identity_fields_compared": ["seed", "profile", "cache_warmth", "db_placement", "machine", "toolchain"]}),
    )
}

fn validate_cpu_quota(machine: &Value, label: &str) -> Result<(), String> {
    let value = machine
        .get("cpu_quota")
        .ok_or_else(|| format!("{label} CPU quota identity missing"))?;
    if value["unlimited"].as_bool() == Some(true) {
        return Ok(());
    }
    if value.get("unavailable").is_some()
        || required_u64(value, "quota_us")? == 0
        || required_u64(value, "period_us")? == 0
    {
        return Err(format!("{label} CPU quota identity unavailable or invalid"));
    }
    Ok(())
}

fn validate_memory_limit(machine: &Value, label: &str) -> Result<(), String> {
    let value = machine
        .get("memory_limit")
        .ok_or_else(|| format!("{label} memory limit identity missing"))?;
    if value["unlimited"].as_bool() == Some(true) {
        return Ok(());
    }
    if value.get("unavailable").is_some() || required_u64(value, "bytes")? == 0 {
        return Err(format!(
            "{label} memory limit identity unavailable or invalid"
        ));
    }
    Ok(())
}

fn environment_digest(report: &Value) -> Result<String, String> {
    let mut payload = report.clone();
    let object = payload
        .as_object_mut()
        .ok_or_else(|| "environment report is not an object".to_owned())?;
    object.remove("environment_digest");
    let canonical = serde_json::to_vec(&payload)
        .map_err(|_| "environment identity cannot be serialized".to_owned())?;
    Ok(format!("{:x}", Sha256::digest(canonical)))
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn compare_dispatch(baseline: &Value, shadow: &Value) -> Result<Value, String> {
    if baseline["trial"].as_str() != Some("dispatch_trial")
        || shadow["trial"].as_str() != Some("dispatch_trial")
    {
        return Err("dispatch artifact identity missing or unexpected".to_owned());
    }
    let tiers_base = baseline["tiers"]
        .as_array()
        .ok_or_else(|| "baseline tiers missing".to_owned())?;
    let tiers_shadow = shadow["tiers"]
        .as_array()
        .ok_or_else(|| "shadow tiers missing".to_owned())?;
    if tiers_base.len() != 4 || tiers_shadow.len() != 4 {
        return Err("dispatch reports must contain exactly four tiers".to_owned());
    }
    let mut timing_regressions = Vec::new();
    for (index, agents) in [1_u64, 8, 32, 100].into_iter().enumerate() {
        let base = &tiers_base[index];
        let candidate = &tiers_shadow[index];
        let expected_seed =
            0x4D37_5F41_5443_4821_u64 ^ (index as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        if required_u64(base, "seed")? != expected_seed
            || required_u64(candidate, "seed")? != expected_seed
        {
            return Err(format!(
                "tier {agents} dispatch seed identity missing or unexpected"
            ));
        }
        for (field, expected) in [
            ("logical_agents", agents),
            ("batches", 400),
            ("commands_per_batch", 64),
            ("commands_submitted", 25_600),
        ] {
            if required_u64(base, field)? != expected || required_u64(candidate, field)? != expected
            {
                return Err(format!(
                    "tier {agents} has missing or unexpected workload field {field}"
                ));
            }
        }
        for field in [
            "seed",
            "commands_submitted",
            "commands_granted",
            "commands_completed",
            "commands_superseded",
            "commands_failed_terminal",
            "commands_retried",
            "commands_postponed",
            "delivery_generation_advances",
        ] {
            if required_u64(base, field)? != required_u64(candidate, field)? {
                return Err(format!(
                    "tier {agents} correctness identity/counter differs at {field}"
                ));
            }
        }
        if base["grants_per_pool"] != candidate["grants_per_pool"]
            || !base["grants_per_pool"].is_object()
            || base["peak_in_flight"] != candidate["peak_in_flight"]
            || !base["peak_in_flight"].is_object()
            || base["wake_actions"] != candidate["wake_actions"]
            || !base["wake_actions"].is_object()
            || base["command_wait_ms"] != candidate["command_wait_ms"]
            || !base["command_wait_ms"].is_object()
            || base["batch_virtual_ms"] != candidate["batch_virtual_ms"]
            || !base["batch_virtual_ms"].is_object()
            || base["shadow_scheduler_comparison"] != candidate["shadow_scheduler_comparison"]
            || !base["shadow_scheduler_comparison"].is_object()
        {
            return Err(format!(
                "tier {agents} dispatch counters or deterministic measurements differ"
            ));
        }
        for report in [base, candidate] {
            let grants = required_u64(report, "commands_granted")?;
            let settled = [
                "commands_completed",
                "commands_superseded",
                "commands_failed_terminal",
            ]
            .into_iter()
            .try_fold(0_u64, |sum, key| {
                sum.checked_add(required_u64(report, key)?)
                    .ok_or_else(|| "settlement counter overflow".to_owned())
            })?;
            let submitted_and_regrants = [
                "commands_submitted",
                "commands_retried",
                "commands_postponed",
            ]
            .into_iter()
            .try_fold(0_u64, |sum, key| {
                sum.checked_add(required_u64(report, key)?)
                    .ok_or_else(|| "grant counter overflow".to_owned())
            })?;
            if required_u64(report, "pending_left")? != 0
                || report["batch_end_slots_zero"].as_bool() != Some(true)
                || required_u64(report, "settle_calls")? != grants
                || report["peak_within_limits"].as_bool() != Some(true)
            {
                return Err(format!(
                    "tier {agents} lacks drained-slot or bounded-dispatch evidence"
                ));
            }
            if settled != 25_600 || submitted_and_regrants != grants {
                return Err(format!("tier {agents} dispatch conservation fails"));
            }
            validate_dispatch_correctness(report, grants, agents)?;
            for (field, expected_samples) in [
                ("dispatch_iteration_ns", 12_800_u64),
                ("command_wait_ms", 64_000),
                ("batch_virtual_ms", 400),
                ("batch_wall_ns", 400),
                ("individual_command_op_ns", 25_600),
                ("individual_batch_sum_ns", 400),
                ("batch_over_individual_permille", 400),
            ] {
                let stat = &report[field];
                if stat.is_null() || required_u64(stat, "samples")? != expected_samples {
                    return Err(format!(
                        "tier {agents} measurement {field} missing or incomplete"
                    ));
                }
                for metric in ["mean", "p50", "p95", "p99"] {
                    required_u64(stat, metric)?;
                }
            }
        }
        for field in [
            "dispatch_iteration_ns",
            "command_wait_ms",
            "batch_virtual_ms",
            "batch_wall_ns",
            "individual_command_op_ns",
            "individual_batch_sum_ns",
            "batch_over_individual_permille",
        ] {
            let b50 = required_u64(&base[field], "p50")?;
            let s50 = required_u64(&candidate[field], "p50")?;
            if s50 > b50 {
                timing_regressions.push(json!({"tier": agents, "measurement": field, "baseline_p50": b50, "shadow_p50": s50}));
            }
        }
    }
    if !timing_regressions.is_empty() {
        return Err(format!(
            "dispatch latency regressed: {timing_regressions:?}"
        ));
    }
    Ok(
        json!({"tiers": 4, "correctness": "zero mismatches and conserved counters", "timing": "all measured p50 values did not regress"}),
    )
}

fn validate_dispatch_correctness(report: &Value, grants: u64, agents: u64) -> Result<(), String> {
    let eq = report
        .get("decision_equivalence")
        .ok_or_else(|| format!("tier {agents} lacks decision equivalence"))?;
    let shadow = report
        .get("shadow_scheduler_comparison")
        .ok_or_else(|| format!("tier {agents} lacks shadow scheduler comparison"))?;
    if required_u64(shadow, "samples")? < 400
        || required_u64(shadow, "mismatches")? != 0
        || shadow["matches"].as_bool() != Some(true)
    {
        return Err(format!(
            "tier {agents} shadow scheduler comparison failed or is incomplete"
        ));
    }
    if required_u64(eq, "settlement_replays")? != grants
        || required_u64(eq, "lane_recompute_mismatches")? != 0
        || required_u64(eq, "stage_lane_mismatches")? != 0
        || required_u64(eq, "settlement_replay_mismatches")? != 0
    {
        return Err(format!(
            "tier {agents} decision correctness evidence missing or regressed"
        ));
    }
    Ok(())
}
fn compare_kernel(
    baseline: &Value,
    shadow: &Value,
    base_env: &Value,
    shadow_env: &Value,
) -> Result<Value, String> {
    if baseline["trial"].as_str() != Some("kernel_trial")
        || shadow["trial"].as_str() != Some("kernel_trial")
    {
        return Err("kernel artifact identity missing or unexpected".to_owned());
    }
    let base_kernel_seed = required_u64(baseline, "seed")?;
    let shadow_kernel_seed = required_u64(shadow, "seed")?;
    if base_kernel_seed != 0x4B45_524E_454C_5452 || shadow_kernel_seed != base_kernel_seed {
        return Err("kernel seed identity missing or unexpected".to_owned());
    }
    let expected_env_seed = required_u64(&base_env["trial"], "seed")?;
    if required_u64(&shadow_env["trial"], "seed")? != expected_env_seed
        || expected_env_seed != base_kernel_seed
    {
        return Err("kernel seed does not match paired environment trial identity".to_owned());
    }
    let base_seed = required_u64(baseline, "seed")?;
    let shadow_seed = required_u64(shadow, "seed")?;
    if base_seed != shadow_seed
        || base_env["trial_seed"].as_u64() != Some(base_seed)
        || shadow_env["trial_seed"].as_u64() != Some(shadow_seed)
    {
        return Err("kernel seeds do not match paired trial identities".to_owned());
    }
    if required_u64(baseline, "batch_commands")? != 64
        || required_u64(shadow, "batch_commands")? != 64
        || baseline["commands_per_batch_checked"].as_bool() != Some(true)
        || shadow["commands_per_batch_checked"].as_bool() != Some(true)
    {
        return Err(
            "kernel batch size or checked command-count evidence missing or unexpected".to_owned(),
        );
    }
    if baseline["batch_commands"] != shadow["batch_commands"]
        || baseline["batches"] != shadow["batches"]
        || baseline["warmup_batches_dropped"] != shadow["warmup_batches_dropped"]
    {
        return Err("kernel workload identity differs".to_owned());
    }
    if baseline["kernel"] != shadow["kernel"]
        || baseline["kernel"].as_str().is_none()
        || baseline["kernel"].as_str() != Some("scarlett_core::admission::admission")
        || required_u64(baseline, "version")? != 1
        || required_u64(shadow, "version")? != 1
        || baseline["seed_format"].as_str() != Some("u64")
        || shadow["seed_format"].as_str() != Some("u64")
        || required_u64(baseline, "batches")? == 0
        || required_u64(baseline, "batches")? != required_u64(shadow, "batches")?
        || required_u64(baseline, "warmup_batches_dropped")?
            != required_u64(shadow, "warmup_batches_dropped")?
        || baseline["scope"].as_str()
            != Some("pure admission decision only; excludes runtime, I/O and allocation accounting")
        || shadow["scope"] != baseline["scope"]
    {
        return Err("kernel workload, version, or scope identity differs or is missing".to_owned());
    }
    validate_kernel_correctness(baseline)?;
    validate_kernel_correctness(shadow)?;
    let mut regressions = Vec::new();
    let before = &baseline["latency"];
    let after = &shadow["latency"];
    if before.is_null() || after.is_null() {
        return Err("kernel latency measurement missing".to_owned());
    }
    let before_samples = required_u64(before, "samples")?;
    let after_samples = required_u64(after, "samples")?;
    if before_samples == 0 || after_samples == 0 {
        return Err("kernel latency measurement has no samples".to_owned());
    }
    for metric in ["mean", "p50", "p95", "p99"] {
        let old = required_u64(before, metric)?;
        let new = required_u64(after, metric)?;
        if old == 0 || new == 0 {
            return Err(format!("kernel latency {metric} missing or zero"));
        }
        if new > old {
            regressions.push(json!({"metric": metric, "baseline": old, "shadow": new}));
        }
    }
    if !regressions.is_empty() {
        return Err(format!("kernel latency regressed: {regressions:?}"));
    }
    Ok(
        json!({"kernel": baseline["kernel"], "seed": base_seed, "correctness": "all scenario outcomes match with zero mismatches", "latency": "mean/p50/p95/p99 did not regress"}),
    )
}

fn validate_kernel_correctness(report: &Value) -> Result<(), String> {
    let correctness = report
        .get("correctness")
        .ok_or_else(|| "kernel correctness evidence missing".to_owned())?;
    if correctness["passed"].as_bool() != Some(true)
        || required_u64(correctness, "mismatches")? != 0
        || required_u64(correctness, "commands_processed")? == 0
    {
        return Err("kernel correctness evidence missing or failing".to_owned());
    }
    let coverage = correctness["scenario_coverage"]
        .as_array()
        .ok_or_else(|| "kernel scenario coverage missing".to_owned())?;
    if coverage.len() != 19
        || coverage
            .iter()
            .any(|scenario| required_u64(scenario, "commands").unwrap_or(0) == 0)
    {
        return Err("kernel scenario coverage missing or unmeasured".to_owned());
    }
    let warmup = report
        .get("warmup_correctness")
        .ok_or_else(|| "kernel warmup correctness missing".to_owned())?;
    if warmup["passed"].as_bool() != Some(true) || required_u64(warmup, "mismatches")? != 0 {
        return Err("kernel warmup correctness evidence failing".to_owned());
    }
    Ok(())
}

fn compare_cohorts(baseline: &Value, shadow: &Value) -> Result<Value, String> {
    if baseline["schema"].as_str() != Some("scarlett.cohort-trial.v1")
        || shadow["schema"].as_str() != Some("scarlett.cohort-trial.v1")
        || baseline["error"].is_object()
        || shadow["error"].is_object()
    {
        return Err("cohort artifact identity missing or unexpected".to_owned());
    }
    if required_f64(baseline, "window_hours")? != required_f64(shadow, "window_hours")? {
        return Err("cohort observation windows differ".to_owned());
    }
    for key in [
        "accepted_changes",
        "unique_integrations",
        "eligible_arrivals",
        "unresolved_eligible_arrivals",
        "attempts",
    ] {
        if required_u64(baseline, key)? != required_u64(shadow, key)? {
            return Err(format!("cohort denominator or outcome differs at {key}"));
        }
    }
    let base_rate = required_f64(baseline, "unique_integrations_per_hour")?;
    let shadow_rate = required_f64(shadow, "unique_integrations_per_hour")?;
    if base_rate <= 0.0 || shadow_rate < base_rate {
        return Err("cohort integration throughput missing or regressed".to_owned());
    }
    if baseline["schema_version"] != 1
        || shadow["schema_version"] != 1
        || baseline["limitations"] != shadow["limitations"]
        || required_u64(baseline, "unique_integrations")?
            != required_u64(baseline, "accepted_changes")?
        || required_u64(shadow, "unique_integrations")? != required_u64(shadow, "accepted_changes")?
        || required_u64(baseline, "eligible_arrivals")? == 0
        || required_u64(shadow, "eligible_arrivals")? == 0
        || required_u64(baseline, "attempts")? == 0
        || required_u64(shadow, "attempts")? == 0
        || required_u64(baseline, "unresolved_eligible_arrivals")? != 0
        || required_u64(shadow, "unresolved_eligible_arrivals")? != 0
    {
        return Err("cohort schema, limitations, integration, eligibility or attempt evidence is incomplete".to_owned());
    }
    let expected_rate =
        required_f64(baseline, "unique_integrations")? / required_f64(baseline, "window_hours")?;
    let shadow_expected_rate =
        required_f64(shadow, "unique_integrations")? / required_f64(shadow, "window_hours")?;
    if (base_rate - expected_rate).abs() > 1e-9 || (shadow_rate - shadow_expected_rate).abs() > 1e-9
    {
        return Err(
            "cohort throughput rate does not reconcile with its counts and window".to_owned(),
        );
    }
    let base_cost = required_f64(&baseline["all_attempt_cost_usd"], "known_subtotal_usd")?;
    let shadow_cost = required_f64(&shadow["all_attempt_cost_usd"], "known_subtotal_usd")?;
    let base_tokens = required_u64(&baseline["uncached_tokens"], "known_subtotal")?;
    let shadow_tokens = required_u64(&shadow["uncached_tokens"], "known_subtotal")?;
    let base_unknown = &baseline["unknown_usage"];
    let shadow_unknown = &shadow["unknown_usage"];
    if base_unknown != shadow_unknown
        || required_u64(base_unknown, "attempts_with_any_unknown_usage")? != 0
        || required_u64(shadow_unknown, "attempts_with_any_unknown_usage")? != 0
    {
        return Err("cohort usage is unknown or incomparable".to_owned());
    }
    if shadow_cost > base_cost || shadow_tokens > base_tokens {
        return Err("cohort cost or uncached-token use regressed".to_owned());
    }
    if baseline["all_attempt_cost_usd"]["per_accepted_change_usd"].is_null()
        || shadow["all_attempt_cost_usd"]["per_accepted_change_usd"].is_null()
        || baseline["uncached_tokens"]["per_accepted_change"].is_null()
        || shadow["uncached_tokens"]["per_accepted_change"].is_null()
    {
        return Err("cohort per-change cost or token measurements missing".to_owned());
    }
    Ok(
        json!({"integrations_per_hour": {"baseline": base_rate, "shadow": shadow_rate}, "cost_usd": {"baseline": base_cost, "shadow": shadow_cost}, "uncached_tokens": {"baseline": base_tokens, "shadow": shadow_tokens}, "unknown_usage": 0}),
    )
}

#[cfg(test)]
mod shadow_scheduler_gate_tests {
    use super::*;

    #[test]
    fn dispatch_correctness_requires_shadow_comparison_evidence() {
        let report = json!({
            "decision_equivalence": {
                "settlement_replays": 1,
                "lane_recompute_mismatches": 0,
                "stage_lane_mismatches": 0,
                "settlement_replay_mismatches": 0
            }
        });
        assert!(validate_dispatch_correctness(&report, 1, 1).is_err());

        let valid = json!({
            "decision_equivalence": {
                "settlement_replays": 1,
                "lane_recompute_mismatches": 0,
                "stage_lane_mismatches": 0,
                "settlement_replay_mismatches": 0
            },
            "shadow_scheduler_comparison": {
                "samples": 400,
                "mismatches": 0,
                "matches": true
            }
        });
        assert!(validate_dispatch_correctness(&valid, 1, 1).is_ok());

        let mut too_few = valid.clone();
        too_few["shadow_scheduler_comparison"]["samples"] = json!(399);
        assert!(validate_dispatch_correctness(&too_few, 1, 1).is_err());

        let failed = json!({
            "decision_equivalence": valid["decision_equivalence"].clone(),
            "shadow_scheduler_comparison": {
                "samples": 400,
                "mismatches": 1,
                "matches": false
            }
        });
        assert!(validate_dispatch_correctness(&failed, 1, 1).is_err());
    }
}

#[cfg(test)]
mod rollback_evidence_tests {
    use super::*;

    fn retained_rehearsal() -> Value {
        let trials = [
            ("correctness", false, Some(80_u64)),
            ("cost", true, Some(101_u64)),
            ("unknown_cost", true, None),
        ]
        .into_iter()
        .map(|(reason, correctness, cost)| {
            json!({
                "injected": reason,
                "observed": {
                    "correctness_passed": correctness,
                    "observed_cost_units": cost,
                    "cost_ceiling_units": 100
                },
                "epochs": [1, 2, 3],
                "pending": 0,
                "restored": "incumbent"
            })
        })
        .collect::<Vec<_>>();
        let evidence = json!({
            "schema": "scarlett.rollback-trial.v1",
            "mode": "rehearsal",
            "scope": "offline aggregate comparison and injected lease rehearsal",
            "release_authorized": false,
            "baseline_sha256": "a".repeat(64),
            "shadow_sha256": "b".repeat(64),
            "shadow_matches": true,
            "trials": trials
        });
        let payload = serde_json::to_vec(&evidence).expect("serialize rehearsal evidence");
        json!({"evidence": evidence, "evidence_sha256": sha256(&payload)})
    }

    #[test]
    fn typed_rehearsal_evidence_is_accepted_but_never_authorizes_live_rollout() {
        let envelope = retained_rehearsal();
        let accepted = validate_rollback(&envelope, &"a".repeat(64), &"b".repeat(64))
            .expect("complete typed rehearsal evidence");
        assert_eq!(accepted["live_authorization"], false);
        assert_eq!(accepted["mode"], "rehearsal");

        let mut live_claim = envelope.clone();
        live_claim["evidence"]["mode"] = json!("live");
        let payload = serde_json::to_vec(&live_claim["evidence"]).expect("serialize live claim");
        live_claim["evidence_sha256"] = json!(sha256(&payload));
        assert!(validate_rollback(&live_claim, &"a".repeat(64), &"b".repeat(64)).is_err());
    }

    #[test]
    fn live_gate_cannot_consume_rehearsal_evidence_as_live_authority() {
        let report = live_denial_report();
        assert_eq!(report["mode"], "live");
        assert_eq!(report["passed"], false);
        assert_eq!(report["rollout_authorized"], false);
        let rehearsal = retained_rehearsal();
        assert!(validate_rollback(&rehearsal, &"a".repeat(64), &"b".repeat(64)).is_ok());
        assert_eq!(rehearsal["evidence"]["mode"], "rehearsal");
    }
    #[test]
    fn rollback_evidence_requires_typed_observations_and_a_valid_digest() {
        let mut envelope = retained_rehearsal();
        envelope["evidence"]["trials"][1]["observed"]["observed_cost_units"] = json!(100);
        let payload =
            serde_json::to_vec(&envelope["evidence"]).expect("serialize altered evidence");
        envelope["evidence_sha256"] = json!(sha256(&payload));
        assert!(validate_rollback(&envelope, &"a".repeat(64), &"b".repeat(64)).is_err());

        let mut bad_digest = retained_rehearsal();
        bad_digest["evidence_sha256"] = json!("0".repeat(64));
        assert!(validate_rollback(&bad_digest, &"a".repeat(64), &"b".repeat(64)).is_err());
    }
}

fn required_u64(value: &Value, key: &str) -> Result<u64, String> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("missing or invalid integer field {key}"))
}

fn required_f64(value: &Value, key: &str) -> Result<f64, String> {
    value
        .get(key)
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
        .ok_or_else(|| format!("missing or invalid finite numeric field {key}"))
}
