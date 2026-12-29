use scarlett_flow::simulation::{
    FaultKind, FaultSchedule, Simulation, Trace, replay, shrink_trace,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Event {
    Begin,
    Crash,
    Commit,
    Noise(u8),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct State {
    begun: bool,
    crashed: bool,
}

fn apply(state: State, event: &Event) -> Result<State, String> {
    match *event {
        Event::Begin if !state.begun && !state.crashed => Ok(State {
            begun: true,
            crashed: false,
        }),
        Event::Begin => Err("duplicate begin".to_owned()),
        Event::Crash if state.begun && !state.crashed => Ok(State {
            begun: true,
            crashed: true,
        }),
        Event::Crash => Err("crash before begin or after crash".to_owned()),
        Event::Commit if state.crashed => Err("commit after crash".to_owned()),
        Event::Commit => Ok(state),
        Event::Noise(_) => Ok(state),
    }
}

fn expected_mismatch(trace: &[Event]) -> Option<usize> {
    let mut state = State {
        begun: false,
        crashed: false,
    };
    for (index, event) in trace.iter().enumerate() {
        match apply(state, event) {
            Ok(next) => state = next,
            Err(_) => return Some(index),
        }
    }
    None
}

fn enumerate(length: usize, prefix: &mut Vec<Event>, output: &mut Vec<Vec<Event>>) {
    if prefix.len() == length {
        output.push(prefix.clone());
        return;
    }
    for event in [Event::Begin, Event::Crash, Event::Commit, Event::Noise(7)] {
        prefix.push(event);
        enumerate(length, prefix, output);
        prefix.pop();
    }
}

#[test]
fn exhaustive_small_schedules_report_the_first_mismatch() {
    let mut traces = Vec::new();
    for length in 0..=4 {
        enumerate(length, &mut Vec::new(), &mut traces);
    }
    for trace in traces {
        let result = replay(
            &trace,
            State {
                begun: false,
                crashed: false,
            },
            apply,
        );
        match expected_mismatch(&trace) {
            Some(index) => assert_eq!(result.expect_err("expected replay mismatch").index, index),
            None => assert!(result.is_ok(), "unexpected mismatch for {trace:?}"),
        }
    }
}

#[test]
fn shrinking_keeps_crash_cause_and_first_mismatch() {
    let trace = Trace::new(vec![
        Event::Noise(1),
        Event::Begin,
        Event::Noise(2),
        Event::Crash,
        Event::Noise(3),
        Event::Commit,
        Event::Noise(4),
    ]);
    let result = shrink_trace(trace.events(), |candidate| {
        replay(
            candidate,
            State {
                begun: false,
                crashed: false,
            },
            apply,
        )
        .is_err_and(|mismatch| {
            mismatch.index
                == candidate
                    .iter()
                    .position(|event| matches!(event, Event::Commit))
                    .unwrap()
        }) && candidate
            .windows(2)
            .any(|pair| pair == [Event::Crash, Event::Noise(3)])
            && candidate.iter().any(|event| matches!(event, Event::Begin))
    });
    assert_eq!(
        result.trace,
        vec![Event::Begin, Event::Crash, Event::Noise(3), Event::Commit]
    );
    let mismatch = replay(
        &result.trace,
        State {
            begun: false,
            crashed: false,
        },
        apply,
    )
    .expect_err("shrunk trace must still fail");
    assert_eq!(mismatch.index, 3);
}

#[test]
fn empty_and_single_event_failures_survive_final_event_removal() {
    let empty: [Event; 0] = [];
    let empty_result = shrink_trace(&empty, |candidate| {
        replay(candidate, (), |state, _| Ok::<_, String>(state)).is_ok() && candidate.is_empty()
    });
    assert!(empty_result.trace.is_empty());
    assert!(empty_result.attempts > 0);

    let single = [Event::Noise(9)];
    let single_result = shrink_trace(&single, |candidate| {
        replay(candidate, (), |state, _| Ok::<_, String>(state)).is_ok() && candidate.len() <= 1
    });
    assert!(single_result.trace.is_empty());
    assert!(single_result.attempts > 0);
}

#[test]
fn seeded_schedules_and_replay_are_repeatable() {
    let kinds = [FaultKind::Crash, FaultKind::Drop, FaultKind::Delay];
    let mut first = Simulation::new(0x5eed);
    let mut second = Simulation::new(0x5eed);
    let left = first
        .fault_schedule(6, &kinds)
        .expect("fault kinds are nonempty");
    let right = second
        .fault_schedule(6, &kinds)
        .expect("fault kinds are nonempty");
    assert_eq!(left, right);
    assert_eq!(left, FaultSchedule::new(left.faults().to_vec()));

    let trace = [Event::Begin, Event::Crash, Event::Commit];
    let first_replay = replay(
        &trace,
        State {
            begun: false,
            crashed: false,
        },
        apply,
    );
    let second_replay = replay(
        &trace,
        State {
            begun: false,
            crashed: false,
        },
        apply,
    );
    assert_eq!(first_replay, second_replay);
    assert_eq!(first_replay.expect_err("commit after crash").index, 2);
}
