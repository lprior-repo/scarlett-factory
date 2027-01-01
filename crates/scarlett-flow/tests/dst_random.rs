
use scarlett_flow::engine::{Admission, Choice, Outcome, Status, Target};
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Retry};
use scarlett_flow::ids::FiringId;
use scarlett_flow::simulation::{FaultKind, Simulation};
use scarlett_flow::{apply, check, replay, start, CheckedGraph, Event, Out, Record, State};
use serde_json::json;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn generate(seed: u64) -> (CheckedGraph, Vec<Event>) {
    let mut sim = Simulation::new(seed);
    let node_count = 3 + sim.choose(6).unwrap_or(0) as usize;

    let mut nodes = Vec::with_capacity(node_count);
    for index in 0..node_count {
        let mut node = Node::new(format!("n{index}"));
        node.retry = Retry {
            attempts: 1 + sim.choose(3).unwrap_or(0),
            initial_ms: sim.choose(1000).unwrap_or(0) as u64,
            factor: 2,
            max_ms: 60_000,
            classes: Vec::new(),
            accept_partial: false,
            on_failure: true,
            on_timeout: true,
            jitter: true,
        };
        if index + 1 < node_count {
            node.groups = vec![Group::first(vec![EdgeId::new(index as u32)])];
        }
        nodes.push(node);
    }
    let edges = (0..node_count - 1)
        .map(|index| Edge::new(EdgeId::new(index as u32), NodeId::new(index as u32), NodeId::new((index + 1) as u32)))
        .collect();
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new((node_count - 1) as u32)),
        ..Graph::default()
    };
    let checked = check(graph).expect("generated chain graph must check");

    let kinds = [
        FaultKind::Drop,
        FaultKind::Duplicate,
        FaultKind::Delay,
        FaultKind::Crash,
        FaultKind::Reorder,
    ];
    let schedule = sim
        .fault_schedule((node_count * 5) as u64, &kinds)
        .expect("non-empty kinds produce a schedule");

    let mut events = vec![
        Event::default(),
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    ];
    for index in 0..node_count {
        let firing = FiringId::new((index + 1) as u32);
        let at = |slot: usize| schedule.at((index * 5 + slot) as u64);
        let decision = match at(0) {
            Some(FaultKind::Delay) => Admission::Skip(Outcome::new(Status::Success, json!({"skip": index}))),
            Some(FaultKind::Crash) | Some(FaultKind::Reorder) => {
                Admission::Block(format!("blocked at node {index}"))
            }
            _ => Admission::Admit,
        };
        events.push(Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision,
        });
        events.push(Event::StepStarted {
            firing,
            attempt: 1,
        });
        let status = match at(1) {
            Some(FaultKind::Delay) => Status::Failure,
            Some(FaultKind::Crash) => Status::TimedOut,
            Some(FaultKind::Duplicate) => Status::PartialSuccess,
            Some(FaultKind::Reorder) => Status::Skipped,
            _ => Status::Success,
        };
        events.push(Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(status, json!({"node": index, "seed": seed})),
        });
        if at(2) == Some(FaultKind::Delay) {
            events.push(Event::Elapsed {
                firing,
                attempt: 1,
            });
        }
        let choice = match at(3) {
            Some(FaultKind::Crash) => Choice {
                group: 0,
                edge: Some(EdgeId::new(index as u32)),
                draw: Some(42),
                reason: Some("faulty".to_owned()),
                blocked: true,
            },
            Some(FaultKind::Reorder) => Choice {
                group: 0,
                edge: None,
                draw: None,
                reason: None,
                blocked: false,
            },
            _ => Choice {
                group: 0,
                edge: Some(EdgeId::new(index as u32)),
                draw: None,
                reason: None,
                blocked: false,
            },
        };
        events.push(Event::Routed {
            firing,
            attempt: 1,
            choices: vec![choice],
        });
        match at(4) {
            Some(FaultKind::Crash) => events.push(Event::Cancel(Target::Root)),
            Some(FaultKind::Delay) => events.push(Event::Kill(Target::Root)),
            Some(FaultKind::Duplicate) => events.push(Event::Deliver {
                firing,
                value: json!({"noise": index}),
            }),
            Some(FaultKind::Drop) => events.push(Event::Progress {
                firing,
                attempt: 1,
                value: json!({"progress": index}),
            }),
            _ => {}
        }
    }
    (checked, events)
}

fn drive(checked: CheckedGraph, events: &[Event]) -> (State, Vec<Record>) {
    let mut state = start(checked);
    let mut log = Vec::new();
    let mut out = Out::default();
    for event in events {
        (state, out) = apply(state, event.clone(), out);
        log.append(&mut out.records);
    }
    (state, log)
}

fn oracle(seed: u64) -> TestResult<()> {
    let (checked, events) = generate(seed);
    let (live, log) = drive(checked.clone(), &events);

    let replayed = replay(checked.clone(), &log)
        .map_err(|error| format!("seed {seed}: replay failed: {error:?}"))?;
    let replayed_twice = replay(checked, &log)
        .map_err(|error| format!("seed {seed}: second replay failed: {error:?}"))?;

    let live_bytes = live.snapshot().map_err(|e| format!("seed {seed}: live snapshot: {e:?}"))?;
    let replay_bytes =
        replayed.snapshot().map_err(|e| format!("seed {seed}: replay snapshot: {e:?}"))?;
    assert_eq!(live_bytes, replay_bytes, "seed {seed}: live vs replay state bytes differ");
    let replay_twice_bytes =
        replayed_twice.snapshot().map_err(|e| format!("seed {seed}: second replay snapshot: {e:?}"))?;
    assert_eq!(replay_bytes, replay_twice_bytes, "seed {seed}: replay vs replay state bytes differ");

    let (checked_again, events_again) = generate(seed);
    let (_, log_again) = drive(checked_again, &events_again);
    let log_bytes = serde_json::to_string(&log)?;
    let log_again_bytes = serde_json::to_string(&log_again)?;
    assert_eq!(log_bytes, log_again_bytes, "seed {seed}: log bytes differ across live drives");

    Ok(())
}

#[test]
fn seeded_campaign() -> TestResult<()> {
    let cases = match std::env::var("SCARLETT_DST_CASES") {
        Ok(value) => value.parse::<u64>()?,
        Err(std::env::VarError::NotPresent) => 1_000,
        Err(error) => return Err(error.into()),
    };
    for seed in 0..cases {
        oracle(seed)?;
    }
    Ok(())
}

#[test]
#[ignore = "scale gate: 100k seeds, run with -- --ignored"]
fn seeded_campaign_100k_seeds() -> TestResult<()> {
    for seed in 0..100_000 {
        oracle(seed)?;
    }
    Ok(())
}

#[test]
fn determinism_smoke_seed_42() -> TestResult<()> {
    oracle(42)?;
    Ok(())
}
