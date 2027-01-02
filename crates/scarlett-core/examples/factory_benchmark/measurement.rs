use super::{Arms, Assessment, Audit, Environment, Error, Manifest, Outcome, Plan, Report, research, trusted_trial};
use scarlett_core::benchmark::{Arm, Comparison};
use std::collections::BTreeMap;

fn summarize(manifest: &Manifest, rows: &[Outcome], environment: &Environment, audit: &Audit)
    -> Result<Arm, Error> {
    let cohort = trusted_trial::cohort(manifest, rows)?;
    let settled = rows.iter().filter_map(|row| row.all_cost_microusd).try_fold(0u64, |sum, value| {
        u64::try_from(value).ok().and_then(|v| sum.checked_add(v)).ok_or(Error::Invalid("charge overflow"))
    })?;
    let missing = rows.iter().filter(|row| row.all_cost_microusd.is_none()).count();
    let cost = cohort.cost_microusd.and_then(|amount| u64::try_from(amount).ok())
        .zip(audit.local_compute_microusd).and_then(|(tickets, local)| tickets.checked_add(local));
    let accepted = rows.iter().filter(|row| row.accepted.is_some()).map(|row| row.id.clone()).collect();
    let rate = cost.filter(|v| *v > 0).map(|v| cohort.accepted_weight as f64 * 1_000_000.0 / v as f64);
    Ok(Arm { environment: environment.clone(), audit: audit.clone(), accepted, weight: cohort.accepted_weight,
        manual: cohort.manual, autonomous: cohort.autonomous, unknown_origin: cohort.unknown_origin,
        unresolved: cohort.unresolved, unresolved_costs: missing + usize::from(audit.local_compute_microusd.is_none()),
        settled_provider_microusd: settled, compute_microusd: cost, elapsed_hours: cohort.elapsed_hours,
        outcomes_per_dollar: rate, integrations_per_hour: cohort.integrations_per_hour })
}

fn compare(base: &Arm, candidate: &Arm, left: &[Outcome], right: &[Outcome]) -> Comparison {
    let Some((b, c)) = base.outcomes_per_dollar.zip(candidate.outcomes_per_dollar) else {
        return Comparison::Indeterminate { reason: "Unresolved or zero compute cost".into() };
    };
    if b <= 0.0 {
        return Comparison::Indeterminate { reason: "No independently accepted baseline outcomes".into() };
    }
    let equivalent = base.unresolved == 0 && candidate.unresolved == 0
        && base.unknown_origin == 0 && candidate.unknown_origin == 0
        && base.audit.escaped_defects.zip(candidate.audit.escaped_defects).is_some_and(|(a,b)| b <= a)
        && base.audit.rollbacks.zip(candidate.audit.rollbacks).is_some_and(|(a,b)| b <= a)
        && base.audit.intervention_minutes.zip(candidate.audit.intervention_minutes).is_some_and(|(a,b)| b <= a)
        && left.iter().zip(right).all(|(a,b)| a.id == b.id && a.accepted.as_ref().zip(b.accepted.as_ref())
            .is_some_and(|(x,y)| x.origin == y.origin));
    Comparison::Measured { productivity_ratio: c/b, quality_preserved: equivalent,
        speedup: equivalent.then(|| base.elapsed_hours / candidate.elapsed_hours) }
}

pub(super) fn report(plan: &Plan, rows: &Arms<Vec<Outcome>>, audit: &Assessment) -> Result<Report, Error> {
    let m = &plan.manifest;
    let e = &plan.environments;
    let costs = &audit.costs_and_quality;
    let conventional = summarize(m, &rows.conventional, &e.conventional, &costs.conventional)?;
    let release = summarize(m, &rows.release, &e.release, &costs.release)?;
    let candidate = summarize(m, &rows.candidate, &e.candidate, &costs.candidate)?;
    let versus_conventional = compare(&conventional, &candidate, &rows.conventional, &rows.candidate);
    let versus_release = compare(&release, &candidate, &rows.release, &rows.candidate);
    let research = research::assess(plan, audit, &rows.candidate, &versus_conventional, &versus_release)?;
    let mut mix = BTreeMap::new();
    for boundary in plan.boundaries.values() { *mix.entry(boundary.kind).or_insert(0) += 1; }
    Ok(Report { trial_id: m.trial_id.clone(), mode: "live_receipts".into(),
        start: m.observation_start.to_rfc3339(), end: m.observation_end.to_rfc3339(), mix,
        conventional, release, candidate, versus_conventional, versus_release, research })
}
