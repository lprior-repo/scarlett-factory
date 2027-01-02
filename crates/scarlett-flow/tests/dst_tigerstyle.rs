use scarlett_flow::engine::{Admission, Choice, Outcome, Status, Target};
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId, Retry};
use scarlett_flow::ids::FiringId;
use scarlett_flow::simulation::{FaultKind, Simulation};
use scarlett_flow::{
    CheckedGraph, Event, Out, Record, State, apply, catch_up, check, replay, start,
};
use serde_json::json;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn choose(sim: &mut Simulation, bound: u32) -> TestResult<u32> {
    sim.choose(bound).ok_or_else(|| "empty choice range".into())
}

fn retry(sim: &mut Simulation) -> TestResult<Retry> {
    Ok(Retry {
        attempts: 1 + choose(sim, 3)?,
        initial_ms: u64::from(choose(sim, 500)?),
        ..Retry::default()
    })
}

fn edge(edges: &mut Vec<Edge>, next: &mut u32, from: u32, to: u32) {
    edges.push(Edge::new(
        EdgeId::new(*next),
        NodeId::new(from),
        NodeId::new(to),
    ));
    *next += 1;
}

fn push_fault(events: &mut Vec<Event>, event: Event, duplicate: bool) {
    events.push(event.clone());
    if duplicate {
        events.push(event);
    }
}

fn generate(seed: u64) -> TestResult<(CheckedGraph, Vec<Event>)> {
    let mut sim = Simulation::new(seed);
    let dag_count = 2 + choose(&mut sim, 4)? as usize;
    let loop_id = dag_count as u32;
    let body_id = loop_id + 1;
    let node_count = dag_count + 2;
    let mut edges = Vec::new();
    let mut next_edge = 0;
    let mut nodes = Vec::with_capacity(node_count);
    for index in 0..dag_count {
        let mut node = Node::new(format!("d{index}"));
        node.retry = retry(&mut sim)?;
        for parent in 0..index {
            if choose(&mut sim, 2)? == 0 {
                edge(&mut edges, &mut next_edge, parent as u32, index as u32);
            }
        }
        nodes.push(node);
    }
    let mut loop_node = Node::new("loop");
    loop_node.retry = retry(&mut sim)?;
    loop_node.join = Join::Any;
    loop_node.max_firings = 2 + choose(&mut sim, 3)?;
    loop_node.budget_explicit = true;
    let mut body = Node::new("body");
    body.retry = retry(&mut sim)?;
    body.max_firings = 2 + choose(&mut sim, 3)?;
    body.budget_explicit = true;
    edge(&mut edges, &mut next_edge, dag_count as u32 - 1, loop_id);
    edge(&mut edges, &mut next_edge, loop_id, body_id);
    edge(&mut edges, &mut next_edge, body_id, loop_id);
    edges.last_mut().ok_or("missing back edge")?.back = true;
    nodes.push(loop_node);
    nodes.push(body);
    for index in 0..node_count {
        let outgoing = edges
            .iter()
            .filter(|e| e.from == NodeId::new(index as u32))
            .map(|e| e.id)
            .collect::<Vec<_>>();
        nodes[index].groups = outgoing
            .into_iter()
            .map(|id| Group::first(vec![id]))
            .collect();
    }
    let graph = Graph {
        nodes,
        edges,
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(body_id)),
        ..Graph::default()
    };
    let checked = check(graph).map_err(|issues| format!("seed {seed}: graph: {issues:?}"))?;
    let kinds = [
        FaultKind::Drop,
        FaultKind::Duplicate,
        FaultKind::Delay,
        FaultKind::Crash,
        FaultKind::Reorder,
    ];
    let schedule = sim
        .fault_schedule((node_count * 6) as u64, &kinds)
        .ok_or("empty fault kinds")?;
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
        let base = index * 6;
        let admitted = Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: match schedule.at(base as u64) {
                Some(FaultKind::Delay) => {
                    Admission::Skip(Outcome::new(Status::Success, json!({"skip": index})))
                }
                Some(FaultKind::Crash) | Some(FaultKind::Reorder) => {
                    Admission::Block(format!("blocked at node {index}"))
                }
                _ => Admission::Admit,
            },
        };
        push_fault(
            &mut events,
            admitted,
            schedule.at((base + 5) as u64) == Some(FaultKind::Duplicate),
        );
        events.push(Event::StepStarted { firing, attempt: 1 });
        let status = match schedule.at((base + 1) as u64) {
            Some(FaultKind::Delay) => Status::Failure,
            Some(FaultKind::Crash) => Status::TimedOut,
            Some(FaultKind::Duplicate) => Status::PartialSuccess,
            Some(FaultKind::Reorder) => Status::Skipped,
            _ => Status::Success,
        };
        let finished = Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(status, json!({"node": index, "seed": seed})),
        };
        push_fault(
            &mut events,
            finished,
            schedule.at((base + 1) as u64) == Some(FaultKind::Duplicate),
        );
        match schedule.at((base + 2) as u64) {
            Some(FaultKind::Reorder) => events.push(Event::Finished {
                firing,
                attempt: 0,
                outcome: Outcome::new(Status::Success, json!({"stale": index})),
            }),
            Some(FaultKind::Delay) => events.push(Event::Elapsed { firing, attempt: 1 }),
            _ => {}
        }
        let edge = checked
            .graph()
            .edges
            .iter()
            .find(|e| e.from == NodeId::new(index as u32))
            .map(|e| e.id);
        let routed = Event::Routed {
            firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: if schedule.at((base + 3) as u64) == Some(FaultKind::Reorder) {
                    None
                } else {
                    edge
                },
                draw: None,
                reason: None,
                blocked: false,
            }],
        };
        push_fault(
            &mut events,
            routed,
            schedule.at((base + 3) as u64) == Some(FaultKind::Duplicate),
        );
        match schedule.at((base + 4) as u64) {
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
    Ok((checked, events))
}

fn drive_from(
    mut state: State,
    events: &[Event],
) -> TestResult<(State, Vec<Record>, Vec<(usize, Vec<u8>)>)> {
    let mut log = Vec::new();
    scarlett_flow::engine::audit(&state)?;
    let mut checkpoints = vec![(0, state.snapshot()?)];
    let mut out = Out::default();
    for event in events {
        (state, out) = apply(state, event.clone(), out);
        scarlett_flow::engine::audit(&state)?;
        log.append(&mut out.records);
        checkpoints.push((log.len(), state.snapshot()?));
    }
    Ok((state, log, checkpoints))
}

fn drive(
    checked: CheckedGraph,
    events: &[Event],
) -> TestResult<(State, Vec<Record>, Vec<(usize, Vec<u8>)>)> {
    drive_from(start(checked), events)
}

fn snapshot(state: &State, seed: u64) -> TestResult<Vec<u8>> {
    scarlett_flow::engine::audit(state).map_err(|error| format!("seed {seed}: audit: {error}"))?;
    state
        .snapshot()
        .map_err(|e| format!("seed {seed}: snapshot: {e:?}").into())
}

fn oracle(seed: u64) -> TestResult<()> {
    let (checked, events) = generate(seed)?;
    let (live, log, checkpoints) = drive(checked.clone(), &events)?;
    let live_bytes = snapshot(&live, seed)?;
    let replayed =
        replay(checked.clone(), &log).map_err(|e| format!("seed {seed}: replay: {e:?}"))?;
    assert_eq!(live_bytes, snapshot(&replayed, seed)?);
    for prefix in 0..=log.len() {
        let replayed = replay(checked.clone(), &log[..prefix])
            .map_err(|e| format!("seed {seed}: record prefix {prefix}: {e:?}"))?;
        let (count, expected) = checkpoints
            .iter()
            .find(|(count, _)| *count >= prefix)
            .ok_or("missing turn checkpoint")?;
        assert_eq!(
            serde_json::to_vec(&replayed.unverified().collect::<Vec<_>>())?,
            serde_json::to_vec(&log[prefix..*count])?,
            "seed {seed}: pending records diverged at record prefix {prefix}"
        );
        let bytes = snapshot(&replayed, seed)?;
        let restored = State::restore(checked.clone(), &bytes)?;
        assert_eq!(snapshot(&restored, seed)?, bytes);
        for state in [replayed, restored] {
            let boundary = catch_up(state, &log[prefix..*count])?;
            assert_eq!(
                *expected,
                snapshot(&boundary, seed)?,
                "seed {seed}: snapshot diverged after completing record prefix {prefix}"
            );
            let recovered = catch_up(boundary, &log[*count..])?;
            assert_eq!(
                live_bytes,
                snapshot(&recovered, seed)?,
                "seed {seed}: recovered record prefix {prefix} diverged"
            );
        }
    }
    for cut in 1..events.len() {
        let (partial, mut recovered_log, _) = drive(checked.clone(), &events[..cut])?;
        let restored = State::restore(checked.clone(), &snapshot(&partial, seed)?)?;
        let (resumed, tail, _) = drive_from(restored, &events[cut..])?;
        recovered_log.extend(tail);
        assert_eq!(
            snapshot(&resumed, seed)?,
            live_bytes,
            "seed {seed}: restart at event {cut} diverged"
        );
        assert_eq!(
            serde_json::to_string(&recovered_log)?,
            serde_json::to_string(&log)?,
            "seed {seed}: log after restart at event {cut} diverged"
        );
    }
    Ok(())
}

#[test]
fn seeded_campaign() -> TestResult<()> {
    let cases = match std::env::var("SCARLETT_DST_CASES") {
        Ok(value) => value.parse::<u64>()?,
        Err(std::env::VarError::NotPresent) => 100,
        Err(error) => return Err(error.into()),
    };
    for seed in 0..cases {
        oracle(seed)?;
    }
    Ok(())
}
