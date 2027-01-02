use super::*;
use chrono::{DateTime, Duration, Utc};
use scarlett_core::benchmark::Comparison;
use serde_json::json;
use trusted_trial::{Accepted, Member, Origin};

const REPO: &str = "https://example.invalid/inventory.git";

fn sample() -> Result<(Plan, Arms<Vec<Outcome>>, Assessment), Error> {
    let start = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).ok_or(Error::Invalid("fixture"))?;
    let mut members = Vec::new();
    let mut boundaries = BTreeMap::new();
    for (index, kind) in [WorkKind::Maintenance, WorkKind::Feature, WorkKind::Defect,
        WorkKind::Performance, WorkKind::Verification].into_iter().enumerate() {
        let id = format!("change-{index}");
        boundaries.insert(id.clone(), Boundary { kind, release_item: format!("release-{index}"),
            release_repository: REPO.into(), release_destination: "refs/heads/main".into() });
        members.push(Member { id, baseline_item: format!("independent-{index}"), candidate_item: format!("candidate-{index}"),
            revision: "a".repeat(40), baseline_repository: REPO.into(), candidate_repository: REPO.into(),
            baseline_destination: "refs/heads/main".into(), candidate_destination: "refs/heads/main".into(),
            weight: if index == 0 { 6 } else { 1 }, clauses: BTreeSet::from([format!("accept-{index}")]),
            gates: BTreeSet::from(["integration".into()]) });
    }
    let manifest = Manifest { org_id: "factory".into(), trial_id: "trial".into(), baseline_project: "independent".into(),
        candidate_project: "candidate".into(), observation_start: start, observation_end: start + Duration::hours(6), members };
    let environment = |name: &str| Environment { version: name.into(), hardware: "workstation".into(),
        tools: "cargo".into(), energy_accounting: "metered".into() };
    let plan = Plan { manifest, boundaries, release_project: "current".into(), research: None,
        environments: Arms { conventional: environment("agent"), release: environment("stable"), candidate: environment("next") } };
    let outcomes = |arm: &str, hours: i64, cost: i64| plan.manifest.members.iter().map(|member| Outcome {
        id: member.id.clone(), all_cost_microusd: Some(cost), queued_at: Some(start), retries: 2,
        completed_at: Some(start + Duration::hours(hours)),
        accepted: Some(Accepted { run_id: format!("{arm}-{}", member.id), effect_id: format!("{arm}-{}", member.id),
            pending_start_id: member.id.clone(), revision: "b".repeat(40), verifier_enrollment: "independent".into(),
            started_at: start + Duration::minutes(15), integrated_at: start + Duration::minutes(30),
            origin: Origin::Autonomous })
    }).collect::<Vec<_>>();
    let rows = Arms { conventional: outcomes("left", 4, 900_000), release: outcomes("current", 3, 700_000),
        candidate: outcomes("right", 2, 400_000) };
    let audit = Audit { local_compute_microusd: Some(500_000), escaped_defects: Some(0), rollbacks: Some(0),
        intervention_minutes: Some(0) };
    Ok((plan, rows, Assessment { inventory: None, costs_and_quality: Arms {
        conventional: audit.clone(), release: audit.clone(), candidate: audit } }))
}

#[test]
fn frozen_mix_requires_matching_boundaries_and_distinct_arms() -> Result<(), Error> {
    let (mut plan, _, _) = sample()?;
    let release = plan.release_manifest()?;
    for (current, planned) in release.members.iter().zip(&plan.manifest.members) {
        assert_eq!(current.revision, planned.revision);
        assert_eq!(current.clauses, planned.clauses);
        assert_eq!(current.gates, planned.gates);
        assert_eq!(current.weight, planned.weight);
    }
    plan.boundaries.get_mut("change-4").ok_or(Error::Invalid("fixture"))?.kind = WorkKind::Feature;
    assert!(plan.release_manifest().is_err());
    plan.boundaries.get_mut("change-4").ok_or(Error::Invalid("fixture"))?.kind = WorkKind::Verification;
    plan.release_project.clone_from(&plan.manifest.candidate_project);
    assert!(plan.release_manifest().is_err());
    Ok(())
}

#[test]
fn complete_charges_and_elapsed_reconciliation_drive_both_ratios() -> Result<(), Error> {
    let (plan, rows, audit) = sample()?;
    let report = measurement::report(&plan, &rows, &audit)?;
    assert_eq!(report.candidate.weight, 10);
    assert_eq!(report.candidate.compute_microusd, Some(2_500_000));
    assert_eq!(report.candidate.outcomes_per_dollar, Some(4.0));
    assert_eq!(report.candidate.integrations_per_hour, 2.5);
    assert_eq!(report.versus_conventional, Comparison::Measured {
        productivity_ratio: 2.0, speedup: Some(2.0), quality_preserved: true });
    assert_eq!(report.versus_release, Comparison::Measured {
        productivity_ratio: 1.6, speedup: Some(1.5), quality_preserved: true });
    Ok(())
}

#[test]
fn failed_work_still_costs_money_and_duplicate_effects_are_refused() -> Result<(), Error> {
    let (plan, mut rows, audit) = sample()?;
    rows.candidate.first_mut().ok_or(Error::Invalid("fixture"))?.accepted = None;
    let report = measurement::report(&plan, &rows, &audit)?;
    assert_eq!(report.candidate.outcomes_per_dollar, Some(1.6));
    assert_eq!(report.candidate.unresolved, 1);
    assert!(matches!(report.versus_release, Comparison::Measured { speedup: None, .. }));
    for row in &mut rows.release {
        row.accepted.as_mut().ok_or(Error::Invalid("fixture"))?.effect_id = "replay".into();
    }
    assert!(matches!(measurement::report(&plan, &rows, &audit), Err(Error::Invalid("duplicate integration"))));
    Ok(())
}

#[test]
fn unresolved_charges_and_empty_baselines_never_publish_economic_gains() -> Result<(), Error> {
    let (plan, mut rows, mut audit) = sample()?;
    for row in &mut rows.conventional { row.accepted = None; }
    rows.release.first_mut().ok_or(Error::Invalid("fixture"))?.all_cost_microusd = None;
    let report = measurement::report(&plan, &rows, &audit)?;
    assert!(matches!(report.versus_conventional, Comparison::Indeterminate { .. }));
    assert!(matches!(report.versus_release, Comparison::Indeterminate { .. }));
    assert_eq!(report.release.settled_provider_microusd, 2_800_000);
    assert_eq!(report.release.outcomes_per_dollar, None);
    audit.costs_and_quality.candidate.local_compute_microusd = None;
    let report = measurement::report(&plan, &rows, &audit)?;
    assert_eq!(report.candidate.compute_microusd, None);
    assert_eq!(report.candidate.integrations_per_hour, 2.5);
    Ok(())
}

#[test]
fn regression_or_unmeasured_quality_withholds_speedup() -> Result<(), Error> {
    let (plan, rows, mut audit) = sample()?;
    for defects in [Some(1), None] {
        audit.costs_and_quality.candidate.escaped_defects = defects;
        let report = measurement::report(&plan, &rows, &audit)?;
        assert!(matches!(report.versus_release, Comparison::Measured { speedup: None, quality_preserved: false, .. }));
    }
    Ok(())
}

#[test]
fn disconnected_and_unrelated_evidence_cannot_establish_a_baseline() -> Result<(), Error> {
    let (mut plan, rows, mut audit) = sample()?;
    plan.research = Some(serde_json::from_value(json!({"order":0,"constraint":"queue", "workload":"aws_inventory_rust"}))?);
    plan.release_manifest()?;
    audit.inventory = Some(serde_json::from_value(json!({"revision":"v4", "rationale":"missing integration",
        "checks":{"rig":{"state":"disconnected"}}}))?);
    let result = measurement::report(&plan, &rows, &audit)?.research.ok_or(Error::Invalid("inventory"))?;
    assert_eq!(result.disposition, "Insufficient evidence");
    assert_eq!(result.evidence.get("restart").map(String::as_str), Some("missing"));
    audit.inventory = Some(serde_json::from_value(json!({"revision":"v4", "rationale":"misattributed",
        "checks":{"rig":{"state":"verified", "outcome":"change-0", "run":"right-change-0", "clause":"accept-0"}}}))?);
    assert!(measurement::report(&plan, &rows, &audit).is_err());
    plan.research = Some(serde_json::from_value(json!({"order":1,"workload":"scarlett","constraint":"queue"}))?);
    assert!(plan.release_manifest().is_err());
    Ok(())
}
