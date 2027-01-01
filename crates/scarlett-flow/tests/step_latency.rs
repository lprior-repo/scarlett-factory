use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, Graph, Group, Node};
use scarlett_flow::ids::{EdgeId, FiringId, NodeId};
use serde_json::json;
use std::rc::Rc;
use std::time::{Duration, Instant};

const CHAIN_NODES: usize = 1999;

const WARMUP_FIRINGS: u32 = 64;

const MEDIAN_GATE: Duration = Duration::from_micros(10);

const SAMPLES_PER_KIND: usize = CHAIN_NODES - WARMUP_FIRINGS as usize + 1;

struct Samples {
    admitted: Vec<Duration>,
    started: Vec<Duration>,
    finished: Vec<Duration>,
    routed: Vec<Duration>,
}

impl Samples {
    fn new() -> Self {
        Self {
            admitted: Vec::with_capacity(SAMPLES_PER_KIND),
            started: Vec::with_capacity(SAMPLES_PER_KIND),
            finished: Vec::with_capacity(SAMPLES_PER_KIND),
            routed: Vec::with_capacity(SAMPLES_PER_KIND),
        }
    }

    fn report(mut self) -> Vec<Duration> {
        let mut mixed = Vec::with_capacity(SAMPLES_PER_KIND * 4);
        let mut medians = Vec::with_capacity(4);
        for (kind, samples) in [
            ("admitted", &mut self.admitted),
            ("started", &mut self.started),
            ("finished", &mut self.finished),
            ("routed", &mut self.routed),
        ] {
            assert_eq!(samples.len(), SAMPLES_PER_KIND, "{kind} sample count");
            samples.sort_unstable();
            let median = samples[samples.len() / 2];
            let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
            println!(
                "step-latency: kind={kind} apply() calls={} median={median:?} p95={p95:?}",
                samples.len()
            );
            medians.push((kind, median));
            mixed.extend_from_slice(samples);
        }
        if !cfg!(debug_assertions) {
            for (kind, median) in medians {
                assert!(
                    median < MEDIAN_GATE,
                    "{kind} median apply() time {median:?} exceeds sanity gate {MEDIAN_GATE:?}"
                );
            }
        }
        mixed
    }
}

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

fn drive(state: State, event: Event, out: &mut Out) -> State {
    let (next, next_out) = apply(state, event, std::mem::take(out));
    *out = next_out;
    next
}

fn timed_apply(state: State, event: Event, out: &mut Out, samples: &mut Samples) -> State {
    let samples = match &event {
        Event::Admitted { .. } => &mut samples.admitted,
        Event::StepStarted { .. } => &mut samples.started,
        Event::Finished { .. } => &mut samples.finished,
        Event::Routed { .. } => &mut samples.routed,
        _ => panic!("only chain lifecycle events are measured"),
    };
    assert!(samples.len() < SAMPLES_PER_KIND);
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

fn timed_firing(
    state: State,
    firing: u32,
    out: &mut Out,
    samples: &mut Samples,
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
    let checked = match check(chain(CHAIN_NODES)) {
        Ok(checked) => checked,
        Err(error) => panic!("chain graph must pass the checker: {error:?}"),
    };
    let mut state = bootstrap(checked);
    let mut out = Out::default();
    let success = Outcome::new(Status::Success, serde_json::Value::Null);

    for firing in 1..=WARMUP_FIRINGS {
        state = warmup_firing(state, firing, &mut out, &success);
    }

    let mut samples = Samples::new();

    for firing in (WARMUP_FIRINGS + 1)..=CHAIN_NODES as u32 {
        state = timed_firing(state, firing, &mut out, &mut samples, &success);
    }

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

    let mut samples = samples.report();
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
