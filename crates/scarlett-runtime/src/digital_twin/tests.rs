use super::*;

#[test]
fn every_fault_recovers_to_one_verified_effect_and_one_charge() -> Result<(), Error> {
    let report = campaign(42)?;
    assert_eq!(report, campaign(42)?);
    assert_ne!(report.schedule, seeded(43)?);
    assert!(!report.claim_blocked);
    for fault in FAULTS {
        assert!(report.schedule.inputs.iter().any(|i| i.fault == fault));
    }
    for job in 0..8 {
        let final_state = report.schedule.inputs.iter().zip(&report.observations).rev()
            .find(|(i, _)| i.job == job).ok_or(Error::InvalidInput)?.1;
        assert_eq!(final_state.decision, Decision::AlreadyComplete);
        assert_eq!(final_state.state, Durable { sealed: true, result: Some(job), remote: Some(job),
            charges_microusd: u64::from(report.schedule.price_microusd), pushes: 1 });
    }
    Ok(())
}

#[test]
fn doubled_recovered_charge_is_blocked_saved_and_reduced() -> Result<(), Error> {
    let report = compare(seeded(7)?, "simulation", |state| {
        if state.result.is_some() { state.charges_microusd *= 2; }
    })?;
    let failure = report.divergence.as_ref().ok_or(Error::InvalidInput)?;
    assert!(report.claim_blocked);
    assert!(failure.reproducer.inputs.len() <= 2);
    assert_eq!(failure.actual.state.charges_microusd, 2 * failure.expected.state.charges_microusd);
    let directory = tempfile::tempdir()?;
    let rerun = replay(&report.save(directory.path())?)?;
    assert_eq!(rerun.schedule, failure.reproducer);
    assert_eq!(rerun.mode, "replay");
    assert_eq!(rerun.live_evidence, "not_run");
    assert!(!rerun.claim_blocked);
    Ok(())
}

#[test]
fn empty_schedule_cannot_pass_as_a_successful_campaign() {
    let schedule = Schedule { seed: 0, price_microusd: 1, inputs: Vec::new() };
    assert!(matches!(compare(schedule, "replay", |_| {}), Err(Error::InvalidInput)));
}
