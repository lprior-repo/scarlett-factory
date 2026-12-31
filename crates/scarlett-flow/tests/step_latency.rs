//! Step-latency measurement: median `apply()` time on a straight chain graph.
//!
//! Builds a chain of N nodes (node i -> node i+1, one group, one edge),
//! drives it through the engine, times every `apply()` call with
//! `std::time::Instant`, and reports the median. Sanity gate: median < 10 us/step.

use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, Graph, Group, Node};
use scarlett_flow::ids::{EdgeId, FiringId, NodeId};
use serde_json::json;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Number of chain nodes (node 0 .. node N-1, plus a sink at node N).
/// Capped by the checker's NodeLimit (2000 nodes total).
const CHAIN_NODES: usize = 1999;

/// Sanity gate for the median `apply()` time (not the 1 us target).
const MEDIAN_GATE: Duration = Duration::from_micros(10);

fn chain(n: usize) -> Graph {
    let mut nodes = Vec::with_capacity(n + 1);
    for index in 0..n {
        let mut node = Node::new(format!("chain-{index}"));
        node.groups = vec![Group::first(vec![EdgeId::new(index as u32)])];
        nodes.push(node);
    }
    nodes.push(Node::new("sink"));
    let mut edges = Vec::with_capacity(n);
    for index in 0..n {
        edges.push(Edge::new(
            EdgeId::new(index as u32),
            NodeId::new(index as u32),
            NodeId::new((index + 1) as u32),
        ));
    }
    Graph {
        nodes,
        edges,
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(n as u32)),
    }
}

fn bootstrap(checked: scarlett_flow::check::CheckedGraph) -> State {
    let state = scarlett_flow::engine::start(checked);
    let state = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"run": "chain"})),
            entry: None,
            execution: 1,
            max_executions: 32,
        },
        Out::default(),
    )
    .0;
    apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    )
    .0
}

fn timed_apply(state: State, event: Event, samples: &mut Vec<Duration>) -> State {
    let start = Instant::now();
    let (next, _out) = apply(state, event, Out::default());
    samples.push(start.elapsed());
    next
}

fn chain_choice(firing: u32) -> Choice {
    Choice {
        group: 0,
        edge: Some(EdgeId::new(firing - 1)),
        draw: None,
        reason: None,
        blocked: false,
    }
}

#[test]
fn chain_apply_median_under_gate() {
    let checked = check(chain(CHAIN_NODES)).expect("chain graph must pass the checker");
    let mut state = bootstrap(checked);
    let mut samples = Vec::new();

    // Chain nodes 0..N-1: firing f (1..=N) routes node f-1 -> node f.
    for firing in 1..=CHAIN_NODES as u32 {
        state = timed_apply(
            state,
            Event::Admitted {
                firing: Some(FiringId::new(firing)),
                attempt: 1,
                decision: Admission::Admit,
            },
            &mut samples,
        );
        state = timed_apply(
            state,
            Event::StepStarted {
                firing: FiringId::new(firing),
                attempt: 1,
            },
            &mut samples,
        );
        state = timed_apply(
            state,
            Event::Finished {
                firing: FiringId::new(firing),
                attempt: 1,
                outcome: Outcome::new(Status::Success, json!({"i": firing})),
            },
            &mut samples,
        );
        state = timed_apply(
            state,
            Event::Routed {
                firing: FiringId::new(firing),
                attempt: 1,
                choices: vec![chain_choice(firing)],
            },
            &mut samples,
        );
    }

    // Sink node N (firing N+1), no outgoing group.
    let sink = FiringId::new(CHAIN_NODES as u32 + 1);
    state = timed_apply(
        state,
        Event::Admitted {
            firing: Some(sink),
            attempt: 1,
            decision: Admission::Admit,
        },
        &mut samples,
    );
    state = timed_apply(
        state,
        Event::StepStarted {
            firing: sink,
            attempt: 1,
        },
        &mut samples,
    );
    state = timed_apply(
        state,
        Event::Finished {
            firing: sink,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"sink": true})),
        },
        &mut samples,
    );
    state = timed_apply(
        state,
        Event::Routed {
            firing: sink,
            attempt: 1,
            choices: Vec::new(),
        },
        &mut samples,
    );
    assert!(state.finished());

    samples.sort_unstable();
    let count = samples.len();
    let median = samples[count / 2];
    let mean = samples.iter().sum::<Duration>() / count as u32;
    println!(
        "step-latency: chain nodes={} apply() calls={} median={:?} mean={:?} min={:?} max={:?}",
        CHAIN_NODES,
        count,
        median,
        mean,
        samples[0],
        samples[count - 1]
    );
    assert!(
        median < MEDIAN_GATE,
        "median apply() time {:?} exceeds sanity gate {:?}",
        median,
        MEDIAN_GATE
    );
}
