use scarlett_flow::simulation::{
    replay, shrink_trace, Fault, FaultKind, FaultSchedule, Simulation, Trace,
};

#[derive(Clone, Debug, Eq, PartialEq)]
enum Event {
    Begin,
    Input(u64),
    Fault(FaultKind),
    Commit,
    Noise(u8),
}

fn preserves_failure(events: &[Event]) -> bool {
    let mut begun = false;
    let mut input_seen = false;
    let mut faulted = false;
    replay(events, (), |(), event| {
        match event {
            Event::Begin if !begun => begun = true,
            Event::Input(value) if begun => {
                input_seen = true;
                let _ = *value;
            }
            Event::Fault(FaultKind::Crash) if input_seen && !faulted => faulted = true,
            Event::Commit if faulted => return Err("recovered after crash".to_owned()),
            Event::Input(value) => {
                let _ = *value;
            }
            Event::Noise(value) => {
                let _ = *value;
            }
            _ => {}
        }
        Ok(())
    })
    .is_err()
}

#[test]
fn shrinking_keeps_causal_prerequisites_and_failure() {
    let mut simulation = Simulation::new(0x5eed);
    let input = simulation.draw_next();
    let trace = Trace::new(vec![
        Event::Noise(1),
        Event::Begin,
        Event::Noise(2),
        Event::Input(input),
        Event::Fault(FaultKind::Crash),
        Event::Noise(3),
        Event::Commit,
        Event::Noise(4),
    ]);

    let result = shrink_trace(trace.events(), preserves_failure);

    assert!(preserves_failure(&result.trace));
    assert_eq!(
        result.trace,
        vec![
            Event::Begin,
            Event::Input(input),
            Event::Fault(FaultKind::Crash),
            Event::Commit,
        ]
    );
    assert!(result.attempts <= trace.events().len() * trace.events().len() * 4);
}

#[test]
fn shrinking_has_stable_candidate_order() {
    let trace = [
        Event::Begin,
        Event::Input(0),
        Event::Noise(8),
        Event::Noise(9),
        Event::Fault(FaultKind::Crash),
        Event::Noise(10),
        Event::Commit,
    ];
    let first = shrink_trace(&trace, preserves_failure);
    let second = shrink_trace(&trace, preserves_failure);

    assert_eq!(first, second);
    assert_eq!(
        first.trace,
        vec![
            Event::Begin,
            Event::Input(0),
            Event::Fault(FaultKind::Crash),
            Event::Commit,
        ]
    );
}

#[test]
fn generated_faults_are_reproducible_and_ordered_before_reduction() -> Result<(), String> {
    let kinds = [FaultKind::Drop, FaultKind::Crash, FaultKind::Delay];
    let mut left = Simulation::new(91);
    let mut right = Simulation::new(91);
    let left_schedule = left
        .fault_schedule(24, &kinds)
        .ok_or_else(|| "nonempty kinds".to_owned())?;
    let right_schedule = right
        .fault_schedule(24, &kinds)
        .ok_or_else(|| "nonempty kinds".to_owned())?;
    assert_eq!(left_schedule, right_schedule);

    let schedule = FaultSchedule::new(vec![
        Fault {
            step: 7,
            kind: FaultKind::Crash,
        },
        Fault {
            step: 2,
            kind: FaultKind::Drop,
        },
        Fault {
            step: 5,
            kind: FaultKind::Delay,
        },
    ]);
    assert_eq!(
        schedule.faults(),
        &[
            Fault {
                step: 2,
                kind: FaultKind::Drop,
            },
            Fault {
                step: 5,
                kind: FaultKind::Delay,
            },
            Fault {
                step: 7,
                kind: FaultKind::Crash,
            },
        ]
    );
    Ok(())
}
