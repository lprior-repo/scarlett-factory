//! Offline rehearsal only. The incumbent supplies the baseline and limits; no remote writes.
use scarlett_core::lease::LeasePool;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{env, error::Error, fs::File, io::Read, path::Path};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const INCUMBENT: usize = 0;
const CANDIDATE: usize = 1;
const MAX_REPORT: u64 = 256 * 1024;

fn report(path: &Path) -> Result<(Value, String)> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_REPORT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_REPORT {
        return Err("oversized trial report".into());
    }
    Ok((
        serde_json::from_slice(&bytes)?,
        format!("{:x}", Sha256::digest(&bytes)),
    ))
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
    fn observe(&mut self, correct: bool, spent: Option<u64>, ceiling: u64) {
        self.draining |= !correct || spent.is_none_or(|n| n > ceiling);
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

fn rehearse(reason: &str, correct: bool, cost: Option<u64>) -> Result<Value> {
    let mut cohort = Cohort::default();
    let old = cohort
        .leases
        .acquire(INCUMBENT)
        .map_err(|_| "incumbent unavailable")?;
    assert!(!cohort.grant(CANDIDATE, old, 0));
    cohort
        .leases
        .release(INCUMBENT)
        .map_err(|_| "handoff failed")?;
    let trial = cohort
        .leases
        .acquire(CANDIDATE)
        .map_err(|_| "candidate unavailable")?;
    assert!(cohort.grant(CANDIDATE, trial, 0));
    cohort.observe(true, Some(100), 100);
    assert!(cohort.grant(CANDIDATE, trial, 1));
    cohort.observe(correct, cost, 100);
    assert!(!cohort.grant(CANDIDATE, trial, 2));
    assert!(!cohort.reconcile(old, 0));
    assert!(cohort.reconcile(trial, 0));
    assert!(!cohort.reconcile(trial, 0));
    assert!(cohort.restore().is_none());
    assert!(cohort.reconcile(trial, 1));
    let restored = cohort.restore().ok_or("rollback failed")?;
    assert!(!cohort.grant(CANDIDATE, trial, 2));
    assert!(!cohort.grant(INCUMBENT, old, 2));
    assert!(cohort.grant(INCUMBENT, restored, 2));
    assert!(cohort.reconcile(restored, 2));
    assert!(cohort.leases.check_invariant());
    Ok(
        json!({"injected":reason,"epochs":[old,trial,restored],"pending":cohort.outstanding.count_ones(),"restored":"incumbent"}),
    )
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let (Some(base), Some(candidate), None) = (args.next(), args.next(), args.next()) else {
        return Err("usage: rollback_trial BASELINE.json SHADOW.json".into());
    };
    let (baseline, base_id) = report(Path::new(&base))?;
    let (shadow, shadow_id) = report(Path::new(&candidate))?;
    let verdict = compare(&baseline, &shadow);
    let trials = if verdict.is_ok() {
        vec![
            rehearse("correctness", false, Some(80))?,
            rehearse("cost", true, Some(101))?,
            rehearse("unknown_cost", true, None)?,
        ]
    } else {
        Vec::new()
    };
    println!(
        "{}",
        json!({"scope":"offline aggregate comparison and injected lease rehearsal", "release_authorized":false,"baseline_sha256":base_id,"shadow_sha256":shadow_id,"shadow_matches":verdict.is_ok(),"trials":trials})
    );
    verdict
}
