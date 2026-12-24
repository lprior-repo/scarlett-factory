use scarlett_core::lease::LeasePool;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    env,
    error::Error,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::atomic::{AtomicU64, Ordering},
};

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;
const INCUMBENT: usize = 0;
const CANDIDATE: usize = 1;
const MAX_REPORT: u64 = 256 * 1024;
const SCHEMA: &str = "scarlett.rollback-trial.v1";
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Rehearsal,
    Live,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Regression {
    Correctness,
    Cost,
    UnknownCost,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct ObservedMetrics {
    correctness_passed: bool,
    observed_cost_units: Option<u64>,
    cost_ceiling_units: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct TrialEvidence {
    injected: Regression,
    observed: ObservedMetrics,
    epochs: [u64; 3],
    pending: u32,
    restored: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    schema: String,
    mode: Mode,
    scope: String,
    release_authorized: bool,
    baseline_sha256: String,
    shadow_sha256: String,
    shadow_matches: bool,
    trials: Vec<TrialEvidence>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct EvidenceEnvelope {
    evidence: Evidence,
    evidence_sha256: String,
}

fn read_report(path: &Path) -> Result<(Value, String)> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_REPORT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_REPORT {
        return Err("oversized trial report".into());
    }
    Ok((serde_json::from_slice(&bytes)?, sha256(&bytes)))
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn number(row: &Value, key: &str) -> Result<u64> {
    row[key]
        .as_u64()
        .ok_or_else(|| format!("missing or invalid {key}").into())
}

// Compare deterministic outcomes only. Elapsed CPU time is not a provider charge.
fn compare(baseline: &Value, shadow: &Value) -> Result<()> {
    let tiers = |v: &Value| v["tiers"].as_array().is_some_and(|a| a.len() == 4);
    if !tiers(baseline) || !tiers(shadow) {
        return Err("incomplete tier set".into());
    }
    for (i, agents) in [1, 8, 32, 100].into_iter().enumerate() {
        let a = &baseline["tiers"][i];
        let b = &shadow["tiers"][i];
        if a["logical_agents"] != agents
            || a["batches"] != 400
            || a["commands_per_batch"] != 64
            || a["commands_submitted"] != 25600
        {
            return Err("unexpected baseline workload".into());
        }
        for key in [
            "logical_agents",
            "seed",
            "batches",
            "commands_per_batch",
            "commands_submitted",
            "commands_granted",
            "commands_completed",
            "commands_superseded",
            "commands_failed_terminal",
            "commands_retried",
            "commands_postponed",
            "delivery_generation_advances",
        ] {
            if number(a, key)? != number(b, key)? {
                return Err(format!("tier {agents} diverged: {key}").into());
            }
        }
        compare_shadow_scheduler_reports(a, b, agents)?;
        for key in [
            "grants_per_pool",
            "peak_in_flight",
            "wake_actions",
            "command_wait_ms",
            "batch_virtual_ms",
        ] {
            if !a[key].is_object() || a[key] != b[key] {
                return Err(format!("tier {agents} diverged: {key}").into());
            }
        }
        let grants = number(a, "commands_granted")?;
        let total = |keys: &[&str]| -> Result<u64> {
            keys.iter().try_fold(0_u64, |sum, key| {
                sum.checked_add(number(a, key)?)
                    .ok_or_else(|| "count overflow".into())
            })
        };
        if total(&[
            "commands_completed",
            "commands_superseded",
            "commands_failed_terminal",
        ])? != 25600
            || total(&[
                "commands_submitted",
                "commands_retried",
                "commands_postponed",
            ])? != grants
        {
            return Err("unaccounted commands".into());
        }
        for row in [a, b] {
            let eq = &row["decision_equivalence"];
            if eq["settlement_replays"] != grants
                || eq["lane_recompute_mismatches"] != 0
                || eq["stage_lane_mismatches"] != 0
                || eq["settlement_replay_mismatches"] != 0
            {
                return Err("missing or divergent decision evidence".into());
            }
        }
    }
    Ok(())
}

fn compare_shadow_scheduler_reports(baseline: &Value, shadow: &Value, agents: usize) -> Result<()> {
    let result = &baseline["shadow_scheduler_comparison"];
    let samples = result["samples"].as_u64();
    if !result.is_object()
        || samples.is_none_or(|count| count < 400)
        || result["mismatches"].as_u64() != Some(0)
        || result["matches"].as_bool() != Some(true)
        || result != &shadow["shadow_scheduler_comparison"]
    {
        return Err(format!(
            "tier {agents} shadow scheduler comparison is missing, divergent, or failed"
        )
        .into());
    }
    Ok(())
}

#[derive(Default)]
struct Cohort {
    leases: LeasePool<2>,
    draining: bool,
    outstanding: u64,
}

impl Cohort {
    fn grant(&mut self, owner: usize, epoch: u64, id: u32) -> bool {
        let Some(bit) = 1u64.checked_shl(id) else {
            return false;
        };
        if self.draining
            || self.leases.owner() != Some(owner)
            || self.leases.fence() != epoch
            || self.outstanding & bit != 0
        {
            return false;
        }
        self.outstanding |= bit;
        true
    }

    fn observe(&mut self, correctness_passed: bool, observed_cost: Option<u64>, ceiling: u64) {
        self.draining |= !correctness_passed || observed_cost.is_none_or(|cost| cost > ceiling);
    }

    fn reconcile(&mut self, epoch: u64, id: u32) -> bool {
        let Some(bit) = 1u64.checked_shl(id) else {
            return false;
        };
        if self.leases.fence() != epoch || self.outstanding & bit == 0 {
            return false;
        }
        self.outstanding &= !bit;
        true
    }

    fn restore(&mut self) -> Option<u64> {
        if !self.draining || self.outstanding != 0 || self.leases.owner() != Some(CANDIDATE) {
            return None;
        }
        self.leases.release(CANDIDATE).ok()?;
        let epoch = self.leases.acquire(INCUMBENT).ok()?;
        self.draining = false;
        Some(epoch)
    }
}

fn injected_observation(regression: Regression) -> ObservedMetrics {
    let (correctness_passed, observed_cost_units) = match regression {
        Regression::Correctness => (false, Some(80)),
        Regression::Cost => (true, Some(101)),
        Regression::UnknownCost => (true, None),
    };
    ObservedMetrics {
        correctness_passed,
        observed_cost_units,
        cost_ceiling_units: 100,
    }
}

fn rehearse(regression: Regression) -> Result<TrialEvidence> {
    let observed = injected_observation(regression);
    let mut cohort = Cohort::default();
    let old = cohort
        .leases
        .acquire(INCUMBENT)
        .map_err(|_| "incumbent unavailable")?;
    if cohort.grant(CANDIDATE, old, 0) {
        return Err("stale candidate epoch granted work".into());
    }
    cohort
        .leases
        .release(INCUMBENT)
        .map_err(|_| "handoff failed")?;
    let trial = cohort
        .leases
        .acquire(CANDIDATE)
        .map_err(|_| "candidate unavailable")?;
    if !cohort.grant(CANDIDATE, trial, 0) {
        return Err("candidate grant was not observed".into());
    }
    cohort.observe(true, Some(100), 100);
    if !cohort.grant(CANDIDATE, trial, 1) {
        return Err("second candidate grant was not observed".into());
    }
    cohort.observe(
        observed.correctness_passed,
        observed.observed_cost_units,
        observed.cost_ceiling_units,
    );
    if cohort.grant(CANDIDATE, trial, 2) || cohort.reconcile(old, 0) {
        return Err("draining or stale epoch admitted an effect".into());
    }
    if !cohort.reconcile(trial, 0) || cohort.reconcile(trial, 0) || cohort.restore().is_some() {
        return Err("in-flight effect reconciliation was not fenced".into());
    }
    if !cohort.reconcile(trial, 1) {
        return Err("second in-flight effect was not reconciled".into());
    }
    let restored = cohort.restore().ok_or("rollback failed")?;
    if cohort.grant(CANDIDATE, trial, 2)
        || cohort.grant(INCUMBENT, old, 2)
        || !cohort.grant(INCUMBENT, restored, 2)
        || !cohort.reconcile(restored, 2)
        || !cohort.leases.check_invariant()
    {
        return Err("restored incumbent lease invariant failed".into());
    }
    Ok(TrialEvidence {
        injected: regression,
        observed,
        epochs: [old, trial, restored],
        pending: cohort.outstanding.count_ones(),
        restored: "incumbent".to_owned(),
    })
}

fn build_evidence(
    base_hash: String,
    shadow_hash: String,
    shadow_matches: bool,
) -> Result<Evidence> {
    let mut trials = Vec::new();
    if shadow_matches {
        for regression in [
            Regression::Correctness,
            Regression::Cost,
            Regression::UnknownCost,
        ] {
            trials.push(rehearse(regression)?);
        }
    }
    Ok(Evidence {
        schema: SCHEMA.to_owned(),
        mode: Mode::Rehearsal,
        scope: "offline aggregate comparison and injected lease rehearsal".to_owned(),
        release_authorized: false,
        baseline_sha256: base_hash,
        shadow_sha256: shadow_hash,
        shadow_matches,
        trials,
    })
}

fn replay(evidence: &Evidence) -> Result<()> {
    if evidence.schema != SCHEMA
        || evidence.mode != Mode::Rehearsal
        || evidence.scope != "offline aggregate comparison and injected lease rehearsal"
        || evidence.release_authorized
    {
        return Err("evidence has unknown schema, scope, mode, or authorization".into());
    }
    if !valid_sha256(&evidence.baseline_sha256) || !valid_sha256(&evidence.shadow_sha256) {
        return Err("evidence report digest is malformed".into());
    }
    let expected = if evidence.shadow_matches {
        [
            Some(Regression::Correctness),
            Some(Regression::Cost),
            Some(Regression::UnknownCost),
        ]
    } else {
        [None, None, None]
    };
    if evidence.trials.len() != expected.iter().filter(|item| item.is_some()).count() {
        return Err("evidence has incomplete rollback trials".into());
    }
    for (trial, expected_regression) in evidence.trials.iter().zip(expected.into_iter().flatten()) {
        let reproduced = rehearse(expected_regression)?;
        if trial != &reproduced {
            return Err(format!("rollback evidence diverged for {expected_regression:?}").into());
        }
    }
    Ok(())
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn evidence_envelope(evidence: &Evidence) -> Result<EvidenceEnvelope> {
    replay(evidence)?;
    let payload = serde_json::to_vec(evidence)?;
    Ok(EvidenceEnvelope {
        evidence: evidence.clone(),
        evidence_sha256: sha256(&payload),
    })
}

fn evidence_bytes(evidence: &Evidence) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&evidence_envelope(evidence)?)?)
}

fn load_evidence(path: &Path) -> Result<Evidence> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_REPORT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_REPORT {
        return Err("oversized retained evidence".into());
    }
    let envelope: EvidenceEnvelope = serde_json::from_slice(&bytes)?;
    let payload = serde_json::to_vec(&envelope.evidence)?;
    if sha256(&payload) != envelope.evidence_sha256 {
        return Err("retained evidence digest mismatch".into());
    }
    replay(&envelope.evidence)?;
    Ok(envelope.evidence)
}

fn recheck_evidence(evidence_path: &Path, baseline: &Path, shadow: &Path) -> Result<Evidence> {
    let evidence = load_evidence(evidence_path)?;
    let (baseline_report, baseline_hash) = read_report(baseline)?;
    let (shadow_report, shadow_hash) = read_report(shadow)?;
    if evidence.baseline_sha256 != baseline_hash || evidence.shadow_sha256 != shadow_hash {
        return Err("retained evidence does not bind the supplied trial reports".into());
    }
    if compare(&baseline_report, &shadow_report).is_ok() != evidence.shadow_matches {
        return Err("retained comparison verdict does not replay from the supplied reports".into());
    }
    Ok(evidence)
}

fn normalized_path(path: &Path) -> Result<PathBuf> {
    if path.exists() {
        return Ok(fs::canonicalize(path)?);
    }
    let file_name = path.file_name().ok_or("path has no filename")?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok(fs::canonicalize(parent)?.join(file_name))
}

fn ensure_distinct_evidence_path(evidence: &Path, inputs: &[&Path]) -> Result<()> {
    let evidence = normalized_path(evidence)?;
    for input in inputs {
        if evidence == normalized_path(input)? {
            return Err("evidence destination must not overwrite a trial report".into());
        }
    }
    Ok(())
}
fn temp_path(path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or("evidence destination has no filename")?;
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let mut temp_name = name.to_os_string();
    temp_name.push(format!(".{}.{}.tmp", std::process::id(), sequence));
    Ok(path.with_file_name(temp_name))
}

fn persist_evidence(path: &Path, evidence: &Evidence) -> Result<()> {
    let bytes = evidence_bytes(evidence)?;
    let temp = temp_path(path)?;
    let write_result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temp);
        return write_result;
    }
    let retained = load_evidence(path)?;
    if &retained != evidence {
        return Err("retained evidence differs from the generated record".into());
    }
    Ok(())
}

fn usage() -> &'static str {
    "usage: rollback_trial --mode rehearsal --evidence FILE BASELINE.json SHADOW.json | rollback_trial --replay EVIDENCE.json BASELINE.json SHADOW.json | rollback_trial --mode live"
}

fn run(args: &[std::ffi::OsString]) -> Result<Option<Evidence>> {
    if args.first().is_some_and(|arg| arg == "--replay") {
        if args.len() != 4 {
            return Err(usage().into());
        }
        let evidence = recheck_evidence(
            Path::new(&args[1]),
            Path::new(&args[2]),
            Path::new(&args[3]),
        )?;
        return Ok(Some(evidence));
    }
    let mut iter = args.iter();
    if iter.next().and_then(|arg| arg.to_str()) != Some("--mode") {
        return Err(usage().into());
    }
    let mode = iter.next().and_then(|arg| arg.to_str()).ok_or(usage())?;
    if mode == "live" {
        if iter.next().is_some() {
            return Err("live mode does not accept offline inputs".into());
        }
        return Err("live rollback actions are unavailable; no live action was attempted".into());
    }
    if mode != "rehearsal" || iter.next().and_then(|arg| arg.to_str()) != Some("--evidence") {
        return Err(usage().into());
    }
    let evidence_path = PathBuf::from(iter.next().ok_or(usage())?);
    let base = iter.next().ok_or(usage())?;
    let candidate = iter.next().ok_or(usage())?;
    if iter.next().is_some() {
        return Err(usage().into());
    }
    ensure_distinct_evidence_path(&evidence_path, &[Path::new(base), Path::new(candidate)])?;
    let (baseline, base_hash) = read_report(Path::new(base))?;
    let (shadow, shadow_hash) = read_report(Path::new(candidate))?;
    let matches = compare(&baseline, &shadow).is_ok();
    let evidence = build_evidence(base_hash, shadow_hash, matches)?;
    persist_evidence(&evidence_path, &evidence)?;
    Ok(Some(evidence))
}

fn main() -> ExitCode {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    match run(&args) {
        Ok(Some(evidence)) => match evidence_envelope(&evidence)
            .and_then(|envelope| serde_json::to_string(&envelope).map_err(Into::into))
        {
            Ok(output) => {
                println!("{output}");
                if evidence.shadow_matches {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                }
            }
            Err(error) => {
                eprintln!("rollback_trial: {error}");
                ExitCode::FAILURE
            }
        },
        Ok(None) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("rollback_trial: {error}\n{}", usage());
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch_file() -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        env::temp_dir().join(format!(
            "scarlett-rollback-{}-{nonce}.json",
            std::process::id()
        ))
    }

    fn matching_evidence() -> Evidence {
        build_evidence("a".repeat(64), "b".repeat(64), true).expect("valid rehearsal evidence")
    }

    #[test]
    fn retained_evidence_replays_and_rechecks_digest() {
        let path = scratch_file();
        let evidence = matching_evidence();
        persist_evidence(&path, &evidence).expect("evidence retained and rechecked");
        let loaded = load_evidence(&path).expect("retained evidence replays");
        assert_eq!(loaded, evidence);
        assert_eq!(loaded.trials[1].observed.observed_cost_units, Some(101));
        let mut envelope: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).expect("read retained evidence"))
                .expect("parse retained evidence");
        envelope["evidence"]["trials"][1]["observed"]["observed_cost_units"] =
            serde_json::json!(99);
        let modified =
            serde_json::to_vec(&envelope["evidence"]).expect("serialize modified evidence");
        envelope["evidence_sha256"] = serde_json::json!(sha256(&modified));
        fs::write(
            &path,
            serde_json::to_vec(&envelope).expect("serialize modified envelope"),
        )
        .expect("tamper retained evidence and recompute unkeyed digest");
        assert!(load_evidence(&path).is_err());
        fs::remove_file(path).expect("remove scratch evidence");
    }

    #[test]
    fn replay_rechecks_the_exact_baseline_and_shadow_bytes() {
        let evidence_path = scratch_file();
        let baseline_path = scratch_file();
        let shadow_path = scratch_file();
        fs::write(&baseline_path, br#"{}"#).expect("write baseline");
        fs::write(&shadow_path, br#"{}"#).expect("write shadow");
        let evidence = build_evidence(sha256(br#"{}"#), sha256(br#"{}"#), false)
            .expect("build replay evidence");
        persist_evidence(&evidence_path, &evidence).expect("retain replay evidence");
        assert_eq!(
            recheck_evidence(&evidence_path, &baseline_path, &shadow_path)
                .expect("exact reports recheck"),
            evidence
        );
        fs::write(&shadow_path, br#"{"shadow":false}"#).expect("change shadow report");
        assert!(recheck_evidence(&evidence_path, &baseline_path, &shadow_path).is_err());
        fs::remove_file(evidence_path).expect("remove evidence");
        fs::remove_file(baseline_path).expect("remove baseline");
        fs::remove_file(shadow_path).expect("remove shadow");
    }

    #[test]
    fn rehearsal_metrics_keep_correctness_cost_and_unknown_distinct() {
        let evidence = matching_evidence();
        let observed = evidence
            .trials
            .iter()
            .map(|trial| &trial.observed)
            .collect::<Vec<_>>();
        assert!(!observed[0].correctness_passed);
        assert_eq!(observed[0].observed_cost_units, Some(80));
        assert!(observed[1].correctness_passed);
        assert_eq!(observed[1].observed_cost_units, Some(101));
        assert_eq!(observed[2].observed_cost_units, None);
        assert!(replay(&evidence).is_ok());
    }

    #[test]
    fn rollback_comparison_requires_identical_shadow_scheduler_evidence() {
        let baseline = scheduler_report();
        assert!(compare(&baseline, &baseline).is_ok());

        let mut missing = baseline.clone();
        missing["tiers"][0]
            .as_object_mut()
            .expect("tier object")
            .remove("shadow_scheduler_comparison");
        assert!(compare(&baseline, &missing).is_err());

        let mut mismatch = baseline.clone();
        mismatch["tiers"][0]["shadow_scheduler_comparison"]["mismatches"] = serde_json::json!(1);
        mismatch["tiers"][0]["shadow_scheduler_comparison"]["matches"] = serde_json::json!(false);
        assert!(compare(&baseline, &mismatch).is_err());

        let mut too_few_samples = baseline.clone();
        too_few_samples["tiers"][0]["shadow_scheduler_comparison"]["samples"] =
            serde_json::json!(399);
        assert!(compare(&baseline, &too_few_samples).is_err());

        let mut divergent_candidate = baseline.clone();
        divergent_candidate["tiers"][0]["shadow_scheduler_comparison"]["samples"] =
            serde_json::json!(401);
        assert!(compare(&baseline, &divergent_candidate).is_err());
    }

    fn scheduler_report() -> Value {
        let tiers = [1, 8, 32, 100]
            .into_iter()
            .enumerate()
            .map(|(index, agents)| {
                serde_json::json!({
                    "logical_agents": agents,
                    "seed": 0x4D37_5F41_5443_4821_u64
                        ^ (index as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15),
                    "batches": 400,
                    "commands_per_batch": 64,
                    "commands_submitted": 25600,
                    "commands_granted": 25600,
                    "commands_completed": 25600,
                    "commands_superseded": 0,
                    "commands_failed_terminal": 0,
                    "commands_retried": 0,
                    "commands_postponed": 0,
                    "delivery_generation_advances": 0,
                    "grants_per_pool": {},
                    "peak_in_flight": {},
                    "wake_actions": {},
                    "command_wait_ms": {},
                    "batch_virtual_ms": {},
                    "decision_equivalence": {
                        "settlement_replays": 25600,
                        "lane_recompute_mismatches": 0,
                        "stage_lane_mismatches": 0,
                        "settlement_replay_mismatches": 0
                    },
                    "shadow_scheduler_comparison": {
                        "samples": 400,
                        "mismatches": 0,
                        "matches": true
                    }
                })
            })
            .collect::<Vec<_>>();
        serde_json::json!({"tiers": tiers})
    }

    #[test]
    fn rehearsal_refuses_to_replace_either_input_report() {
        let path = scratch_file();
        fs::write(&path, br#"{}"#).expect("write report");
        let error = ensure_distinct_evidence_path(&path, &[&path])
            .expect_err("evidence must not overwrite its source report");
        assert!(error.to_string().contains("must not overwrite"));
        assert_eq!(fs::read(&path).expect("read unchanged report"), br#"{}"#);
        fs::remove_file(path).expect("remove scratch report");
    }
    #[test]
    fn live_mode_fails_closed_without_creating_an_evidence_file() {
        let path = scratch_file();
        let args = vec!["--mode".into(), "live".into()];
        let error = run(&args).expect_err("live action must be unavailable");
        assert!(error.to_string().contains("no live action was attempted"));
        assert!(!path.exists());
    }
}
