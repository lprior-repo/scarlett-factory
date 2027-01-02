use super::{Assessment, Error, Manifest, Outcome, Plan, valid};
use scarlett_core::benchmark::{Comparison, Research};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use std::collections::BTreeMap;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Workload { AwsInventoryRust, Scarlett }

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Program {
    order: u8,
    constraint: String,
    workload: Workload,
    baseline_trial: Option<String>,
    baseline_project: Option<String>,
}

impl Program {
    pub(super) fn validate(&self) -> Result<(), Error> {
        if self.order > 4 || !valid(&self.constraint) { return Err(Error::Invalid("research program")); }
        match (&self.workload, self.order, &self.baseline_trial, &self.baseline_project) {
            (Workload::AwsInventoryRust, 0, None, None) => Ok(()),
            (_, 1..=4, Some(trial), Some(project)) if valid(trial) && valid(project) => Ok(()),
            _ => Err(Error::Invalid("start with an AWS Inventory Rust baseline")),
        }
    }

    fn required(&self) -> &'static [&'static str] {
        match self.order {
            0 => &["agent_api", "v4_contracts", "ui_request", "rig", "tools", "verification",
                "integration", "restart", "fresh_checkout", "invalid_evidence_refused"],
            1 => &["held_out", "search", "graph", "incremental", "generation_feedback"],
            2 => &["scoped_invalidation", "model_correspondence", "scheduler_recovery", "incumbent_checks"],
            3 => &["shared_inference", "distributed_compute", "cache_misses", "host_loss", "recovery", "workstation"],
            _ => &["transport_bottleneck", "simpler_transport", "end_to_end"],
        }
    }
}

pub(super) async fn require_baseline(tx: &mut Transaction<'_, Postgres>, m: &Manifest, p: &Program)
    -> Result<(), Error> {
    if p.order == 0 { return Ok(()); }
    let ready: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM public.factory_benchmark_reports
        WHERE org_id=$1 AND project_id=$2 AND trial_id=$3 AND report->'research'->>'order'='0'
        AND report->'research'->>'workload'='AWS Inventory Rust'
        AND report->'research'->>'disposition'='Baseline established' AND captured_at < $4)")
        .bind(&m.org_id).bind(&p.baseline_project).bind(&p.baseline_trial).bind(m.observation_start)
        .fetch_one(&mut **tx).await?;
    if !ready { return Err(Error::Invalid("verified baseline required before experiments")); }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state", deny_unknown_fields)]
enum Entry {
    Verified { outcome: String, run: String, clause: String },
    Disconnected,
    Historical,
    Missing,
    Superseded,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Inventory {
    revision: String,
    rationale: String,
    checks: BTreeMap<String, Entry>,
}

fn classify(entry: &Entry, m: &Manifest, rows: &[Outcome]) -> Result<(String, bool), Error> {
    let label = match entry {
        Entry::Verified { outcome, run, clause } => {
            let pinned = m.members.iter().any(|member| member.id == *outcome && member.clauses.contains(clause));
            let accepted = rows.iter().any(|row| row.id == *outcome && row.accepted.as_ref()
                .is_some_and(|a| a.run_id == *run && a.origin != super::trusted_trial::Origin::Unknown));
            if !pinned || !accepted { return Err(Error::Invalid("unverified inventory claim")); }
            return Ok((format!("verified: {outcome} / {run} / {clause}"), true));
        }
        Entry::Disconnected => "disconnected",
        Entry::Historical => "historical",
        Entry::Missing => "missing",
        Entry::Superseded => "superseded",
    };
    Ok((label.into(), false))
}

pub(super) fn assess(plan: &Plan, audit: &Assessment, rows: &[Outcome], baseline: &Comparison,
    release: &Comparison) -> Result<Option<Research>, Error> {
    let (program, inventory) = match (&plan.research, &audit.inventory) {
        (None, None) => return Ok(None),
        (Some(p), Some(i)) if valid(&i.revision) && valid(&i.rationale) && i.checks.len() <= 64 => (p,i),
        _ => return Err(Error::Invalid("versioned research inventory and rationale required")),
    };
    let mut evidence = BTreeMap::from([("inventory_revision".into(), inventory.revision.clone())]);
    let mut complete = true;
    let mut trace = None;
    let missing = Entry::Missing;
    for key in program.required() {
        let entry = inventory.checks.get(*key).unwrap_or(&missing);
        if let Entry::Verified { run, clause, .. } = entry {
            if clause != *key {
                return Err(Error::Invalid("research check must match its signed acceptance clause"));
            }
            if program.order == 0 && matches!(*key, "ui_request" | "rig" | "tools" | "verification"
                | "integration" | "restart" | "fresh_checkout")
                && trace.replace(run.as_str()).is_some_and(|prior| prior != run.as_str()) {
                return Err(Error::Invalid("baseline trace must reference one accepted run"));
            }
        }
        let (label, verified) = classify(entry, &plan.manifest, rows)?;
        complete &= verified;
        evidence.insert((*key).to_owned(), label);
    }
    if inventory.checks.keys().any(|key| !program.required().contains(&key.as_str())) {
        return Err(Error::Invalid("unknown inventory check"));
    }
    let preserved = |c: &Comparison| matches!(c, Comparison::Measured { quality_preserved: true, .. });
    let disposition = if !complete || !preserved(baseline) || !preserved(release) {
        "Insufficient evidence"
    } else if program.order == 0 {
        "Baseline established"
    } else if matches!(release, Comparison::Measured { productivity_ratio, speedup: Some(speed), .. }
        if *productivity_ratio >= 1.0 && *speed > 1.0) {
        "Independent review required; rollout not authorized"
    } else {
        "Retain simpler design"
    };
    let workload = match program.workload { Workload::AwsInventoryRust => "AWS Inventory Rust", Workload::Scarlett => "Scarlett" };
    Ok(Some(Research { order: program.order, workload: workload.into(), constraint: program.constraint.clone(),
        rationale: inventory.rationale.clone(), evidence, disposition: disposition.into() }))
}
