//! Step-latency measurement: median `apply()` time on a straight chain graph.
//!
//! Builds a chain of N nodes (node i -> node i+1, one group, one edge),
//! drives it through the engine, times every `apply()` call with
//! `std::time::Instant`, and reports the median. Sanity gate: median < 10 us/step.
//!
//! Measurement methodology: a warmup phase drives the first
//! [`WARMUP_FIRINGS`] firings untimed so caches, the allocator and the
//! reusable [`Out`] buffers are hot before timing begins. The timed phase
//! then measures steady-state `apply()` cost. The `Out` buffer is reused
//! across calls (as the engine intends: `apply` clears it at entry), and
//! the `Finished` outcome is a prebuilt, minimal `Value::Null` payload
//! cloned per event, so the measurement reflects engine dispatch cost
//! rather than per-event JSON construction.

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

/// Number of firings driven untimed to warm caches, the allocator and the
/// reusable `Out` buffers before the timed phase. Warmup firings are
/// ordinary chain firings; the timed phase continues from firing
/// `WARMUP_FIRINGS + 1`.
const WARMUP_FIRINGS: u32 = 64;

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
        params: Default::default(),
        env: Default::default(),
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

/// Drive one event through `apply`, reusing `out` (cleared at entry by the
/// engine) so the timed region measures dispatch, not fresh allocation.
fn drive(state: State, event: Event, out: &mut Out) -> State {
    let (next, next_out) = apply(state, event, std::mem::take(out));
    *out = next_out;
    next
}

fn timed_apply(state: State, event: Event, out: &mut Out, samples: &mut Vec<Duration>) -> State {
    let start = Instant::now();
    let next = drive(state, event, out);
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

/// Drive one full chain firing (Admit -> StepStarted -> Finished -> Routed)
/// untimed. Used only for the warmup phase.
fn warmup_firing(state: State, firing: u32, out: &mut Out, success: &Outcome) -> State {
    let state = drive(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(firing)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    let state = drive(
        state,
        Event::StepStarted {
            firing: FiringId::new(firing),
            attempt: 1,
        },
        out,
    );
    let state = drive(
        state,
        Event::Finished {
            firing: FiringId::new(firing),
            attempt: 1,
            outcome: success.clone(),
        },
        out,
    );
    drive(
        state,
        Event::Routed {
            firing: FiringId::new(firing),
            attempt: 1,
            choices: vec![chain_choice(firing)],
        },
        out,
    )
}

/// Drive one full chain firing (Admit -> StepStarted -> Finished -> Routed)
/// timed. Used for the timed phase.
fn timed_firing(
    state: State,
    firing: u32,
    out: &mut Out,
    samples: &mut Vec<Duration>,
    success: &Outcome,
) -> State {
    let state = timed_apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(firing)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
        samples,
    );
    let state = timed_apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(firing),
            attempt: 1,
        },
        out,
        samples,
    );
    let state = timed_apply(
        state,
        Event::Finished {
            firing: FiringId::new(firing),
            attempt: 1,
            outcome: success.clone(),
        },
        out,
        samples,
    );
    timed_apply(
        state,
        Event::Routed {
            firing: FiringId::new(firing),
            attempt: 1,
            choices: vec![chain_choice(firing)],
        },
        out,
        samples,
    )
}

#[test]
fn chain_apply_median_under_gate() {
    let checked = check(chain(CHAIN_NODES)).expect("chain graph must pass the checker");
    let mut state = bootstrap(checked);
    let mut out = Out::default();
    // Prebuilt minimal success outcome: cloned per Finished event so the
    // timed region measures engine dispatch, not JSON construction.
    let success = Outcome::new(Status::Success, serde_json::Value::Null);

    // Warmup: drive the first WARMUP_FIRINGS firings untimed so caches,
    // the allocator and the reusable Out buffers are hot.
    for firing in 1..=WARMUP_FIRINGS {
        state = warmup_firing(state, firing, &mut out, &success);
    }

    let mut samples = Vec::with_capacity(((CHAIN_NODES as u32 - WARMUP_FIRINGS) as usize) * 4 + 4);

    // Chain nodes WARMUP_FIRINGS..N-1: firing f routes node f-1 -> node f.
    for firing in (WARMUP_FIRINGS + 1)..=CHAIN_NODES as u32 {
        state = timed_firing(state, firing, &mut out, &mut samples, &success);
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
        &mut out,
        &mut samples,
    );
    state = timed_apply(
        state,
        Event::StepStarted {
            firing: sink,
            attempt: 1,
        },
        &mut out,
        &mut samples,
    );
    state = timed_apply(
        state,
        Event::Finished {
            firing: sink,
            attempt: 1,
            outcome: success.clone(),
        },
        &mut out,
        &mut samples,
    );
    state = timed_apply(
        state,
        Event::Routed {
            firing: sink,
            attempt: 1,
            choices: Vec::new(),
        },
        &mut out,
        &mut samples,
    );
    assert!(state.finished());

    samples.sort_unstable();
    let count = samples.len();
    assert!(count > 0, "timed phase must record samples");
    let median = samples[count / 2];
    let mean = samples.iter().sum::<Duration>() / count as u32;
    println!(
        "step-latency: chain nodes={} warmup_firings={} apply() calls={} median={:?} mean={:?} min={:?} max={:?}",
        CHAIN_NODES,
        WARMUP_FIRINGS,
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
