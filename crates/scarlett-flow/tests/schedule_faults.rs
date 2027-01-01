use scarlett_flow::simulation::{
    campaign, replay, shrink_trace, Fault, FaultKind, FaultSchedule, Simulation, Trace,
};

#[derive(Clone, Debug, Eq, PartialEq)]
enum Delivery {
    Worker { worker: u8, attempt: u8 },
    Timer { worker: u8, attempt: u8 },
    Ack { worker: u8, attempt: u8 },
}

fn seeded_trace(seed: u64) -> Result<(FaultSchedule, Trace<Delivery>), String> {
    let mut simulation = Simulation::new(seed);
    let schedule = simulation
        .fault_schedule(
            12,
            &[
                FaultKind::Crash,
                FaultKind::Delay,
                FaultKind::Drop,
                FaultKind::Duplicate,
                FaultKind::Reorder,
            ],
        )
        .ok_or_else(|| "non-empty fault kinds produce a schedule".to_owned())?;
    let mut trace = Trace::new(Vec::new());
    for worker in 0..3 {
        trace.push(Delivery::Worker { worker, attempt: 0 });
        trace.push(Delivery::Timer { worker, attempt: 1 });
        trace.push(Delivery::Worker { worker, attempt: 1 });
        trace.push(Delivery::Ack { worker, attempt: 1 });
    }
    Ok((schedule, trace))
}

fn apply_delivery(state: Vec<(u8, u8)>, delivery: &Delivery) -> Result<Vec<(u8, u8)>, String> {
    let mut next = state;
    match *delivery {
        Delivery::Worker { worker, attempt } => {
            if next.iter().any(|(seen_worker, seen_attempt)| {
                *seen_worker == worker && *seen_attempt == attempt
            }) {
                return Err(format!("duplicate worker delivery {worker}:{attempt}"));
            }
            next.push((worker, attempt));
        }
        Delivery::Timer { worker, attempt } => {
            if attempt == 0
                || !next.iter().any(|(seen_worker, seen_attempt)| {
                    *seen_worker == worker && *seen_attempt + 1 == attempt
                })
            {
                return Err(format!("timer without prior attempt {worker}:{attempt}"));
            }
        }
        Delivery::Ack { worker, attempt } => {
            if !next.iter().any(|(seen_worker, seen_attempt)| {
                *seen_worker == worker && *seen_attempt == attempt
            }) {
                return Err(format!("ack without delivery {worker}:{attempt}"));
            }
        }
    }
    Ok(next)
}

#[test]
fn seeded_multi_worker_schedule_replays_in_trace_order() -> Result<(), String> {
    let (schedule, trace) = seeded_trace(0x5eed)?;
    assert!(schedule
        .faults()
        .windows(2)
        .all(|pair| pair[0].step <= pair[1].step));
    let replayed = replay(trace.events(), Vec::new(), apply_delivery)
        .map_err(|error| format!("the intact multi-worker trace is replayable: {error:?}"))?;
    assert_eq!(replayed.len(), 6);
    assert_eq!(replayed[0], (0, 0));
    assert_eq!(replayed[5], (2, 1));
    Ok(())
}

#[test]
fn fault_schedule_preserves_distinct_seed_decisions() -> Result<(), String> {
    let (first_schedule, _) = seeded_trace(41)?;
    let (second_schedule, _) = seeded_trace(42)?;
    let mut first = Simulation::new(41);
    let mut second = Simulation::new(42);
    assert_ne!(first.draw_next(), second.draw_next());
    assert!(first_schedule
        .faults()
        .iter()
        .chain(second_schedule.faults())
        .all(|fault| matches!(
            fault.kind,
            FaultKind::Crash
                | FaultKind::Delay
                | FaultKind::Drop
                | FaultKind::Duplicate
                | FaultKind::Reorder
        )));
    Ok(())
}

#[test]
fn replay_stops_at_first_faulted_delivery() -> Result<(), String> {
    let trace = [
        Delivery::Worker {
            worker: 0,
            attempt: 0,
        },
        Delivery::Timer {
            worker: 0,
            attempt: 1,
        },
        Delivery::Ack {
            worker: 1,
            attempt: 1,
        },
        Delivery::Worker {
            worker: 1,
            attempt: 1,
        },
    ];
    let error = match replay(&trace, Vec::new(), apply_delivery) {
        Ok(_) => return Err("out-of-order ack must fail".to_owned()),
        Err(error) => error,
    };
    assert_eq!(error.index, 2);
    assert!(error.message.contains("ack without delivery"));
    Ok(())
}

#[test]
fn shrinking_delivery_failure_keeps_crash_and_timer_boundary() -> Result<(), String> {
    let trace = vec![
        Delivery::Worker {
            worker: 0,
            attempt: 0,
        },
        Delivery::Timer {
            worker: 0,
            attempt: 1,
        },
        Delivery::Worker {
            worker: 0,
            attempt: 1,
        },
        Delivery::Ack {
            worker: 1,
            attempt: 1,
        },
        Delivery::Worker {
            worker: 1,
            attempt: 1,
        },
        Delivery::Timer {
            worker: 1,
            attempt: 1,
        },
    ];
    let shrunk = shrink_trace(&trace, |candidate| {
        let Err(error) = replay(candidate, Vec::new(), apply_delivery) else {
            return false;
        };
        error.index == 3
            && error.message.contains("ack without delivery")
            && candidate.iter().any(|event| {
                matches!(
                    event,
                    Delivery::Timer {
                        worker: 0,
                        attempt: 1
                    }
                )
            })
            && candidate.iter().any(|event| {
                matches!(
                    event,
                    Delivery::Ack {
                        worker: 1,
                        attempt: 1
                    }
                )
            })
    });
    let error = match replay(&shrunk.trace, Vec::new(), apply_delivery) {
        Ok(_) => return Err("shrinking must preserve the missing delivery failure".to_owned()),
        Err(error) => error,
    };
    assert_eq!(error.index, 3);
    assert!(error.message.contains("ack without delivery"));
    assert!(shrunk.trace.iter().any(|event| matches!(
        event,
        Delivery::Timer {
            worker: 0,
            attempt: 1
        }
    )));
    assert!(shrunk.trace.iter().any(|event| matches!(
        event,
        Delivery::Ack {
            worker: 1,
            attempt: 1
        }
    )));
    assert!(shrunk.trace.len() < trace.len());
    Ok(())
}

#[test]
fn campaign_visits_each_seed_once() -> Result<(), String> {
    let mut seeds = Vec::new();
    campaign(|simulation| seeds.push(simulation.seed()), 100, 4)
        .map_err(|error| format!("campaign has work: {error:?}"))?;
    assert_eq!(seeds, vec![100, 101, 102, 103]);
    Ok(())
}

#[test]
fn explicit_schedule_orders_crash_timer_and_delivery_faults() -> Result<(), String> {
    let schedule = FaultSchedule::new(vec![
        Fault {
            step: 8,
            kind: FaultKind::Delay,
        },
        Fault {
            step: 2,
            kind: FaultKind::Crash,
        },
        Fault {
            step: 5,
            kind: FaultKind::Drop,
        },
    ]);
    assert_eq!(schedule.at(2), Some(FaultKind::Crash));
    assert_eq!(schedule.at(5), Some(FaultKind::Drop));
    assert_eq!(schedule.at(8), Some(FaultKind::Delay));
    assert_eq!(schedule.at(7), None);
    Ok(())
}
