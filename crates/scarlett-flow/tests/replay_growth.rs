use std::rc::Rc;

use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Node, NodeId, Permission, Retry};
use scarlett_flow::ids::FiringId;
use scarlett_flow::splice::Splice;
use scarlett_flow::{CheckedGraph, catch_up, check, replay};
use serde_json::json;

fn graph() -> CheckedGraph {
    let mut plan = Node::new("plan");
    plan.splice = Permission::Append;
    plan.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut publish = Node::new("publish");
    publish.splice = Permission::Append;
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![plan, publish],
        entries: vec![NodeId::new(0)],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        finish: Some(NodeId::new(1)),
        ..Graph::default()
    })
    .expect("valid producer and continuation")
}

fn append(node: Node) -> Outcome {
    let mut outcome = Outcome::new(Status::Success, json!({"z": 1, "a": 2}));
    outcome.splice = Some(Splice {
        mode: Permission::Append,
        pieces: vec![Graph {
            params: Default::default(),
            env: Default::default(),
            nodes: vec![node],
            entries: vec![NodeId::new(0)],
            ..Graph::default()
        }],
    });
    outcome
}

#[derive(Default)]
struct Trace {
    log: Vec<Record>,
    turns: Vec<Out>,
    checkpoints: Vec<(usize, State)>,
}

impl Trace {
    fn turn(&mut self, state: State, event: Event) -> State {
        let (state, out) = apply(state, event, Out::default());
        assert!(state.errors().is_empty(), "{out:?}");
        self.log.extend_from_slice(&out.records);
        self.turns.push(out);
        state
    }

    fn last(&self) -> &Out {
        self.turns.last().expect("completed turn")
    }

    fn checkpoint(&mut self, state: &State) {
        let cut = self.log.len() - self.last().records.len() + 1;
        let partial = replay(graph(), &self.log[..cut]).expect("prefix through host");
        assert!(partial.unverified().eq(self.log[cut..].iter()));
        let before = replay(graph(), &self.log[..cut - 1]).expect("prefix before host");
        for (source, offset) in [(state, self.log.len()), (&partial, cut), (&before, cut - 1)] {
            let bytes = source.snapshot().expect("snapshot dynamic state");
            let restored = State::restore(graph(), &bytes).expect("restore dynamic state");
            assert!(restored.unverified().eq(source.unverified()));
            let recovered = catch_up(restored, &self.log[offset..]).expect("verify turn tail");
            assert_eq!(owed(&recovered), owed(state));
            assert_eq!(recovered.pending_starts(), state.pending_starts());
            self.checkpoints.push((self.turns.len(), recovered));
        }
    }

    fn verify(self, status: RunStatus) {
        for (start, mut state) in self.checkpoints {
            for expected in &self.turns[start..] {
                let Record::Host(event) = &expected.records[0] else {
                    panic!("missing host event");
                };
                let (next, out) = apply(state, event.to_owned(), Out::default());
                assert_eq!(
                    serde_json::to_vec(&out).expect("encode recovered turn"),
                    serde_json::to_vec(expected).expect("encode original turn"),
                    "resuming after turn {start}"
                );
                state = next;
            }
            assert!(state.finished());
            assert_eq!(state.status(), status);
            assert!(owed(&state).is_empty());
            assert!(state.pending_starts().is_empty());
        }
    }

    fn admissions(&self) -> Vec<FiringId> {
        self.last()
            .commands
            .iter()
            .filter_map(|command| match command {
                Command::Admit { firing, .. } => *firing,
                _ => None,
            })
            .collect()
    }

    fn run(&mut self, state: State, firing: FiringId, node: u32) -> State {
        let state = self.turn(
            state,
            Event::Admitted {
                firing: Some(firing),
                attempt: 1,
                decision: Admission::Admit,
            },
        );
        assert_eq!(state.attempt(firing), Some((NodeId::new(node), 1)));
        assert!(self.last().commands.iter().any(|command| matches!(command,
            Command::Start { firing: id, node: actual, .. }
                if *id == firing && *actual == NodeId::new(node)
        )));
        self.turn(state, Event::StepStarted { firing, attempt: 1 })
    }

    fn finish(&mut self, state: State, firing: FiringId, outcome: Outcome) -> State {
        self.turn(
            state,
            Event::Finished {
                firing,
                attempt: 1,
                outcome,
            },
        )
    }

    fn route(&mut self, state: State, firing: FiringId) -> State {
        let choices = self
            .last()
            .commands
            .iter()
            .find_map(|command| match command {
                Command::Resolve {
                    firing: id, groups, ..
                } if *id == firing => Some(
                    groups
                        .iter()
                        .map(|group| Choice {
                            group: group.group,
                            edge: Some(group.candidates[0].edge),
                            draw: None,
                            reason: None,
                            blocked: false,
                        })
                        .collect(),
                ),
                _ => None,
            })
            .expect("pending route");
        self.turn(
            state,
            Event::Routed {
                firing,
                attempt: 1,
                choices,
            },
        )
    }

    fn succeed(&mut self, state: State, firing: FiringId) -> State {
        let state = self.finish(state, firing, Outcome::new(Status::Success, json!(null)));
        self.route(state, firing)
    }

    fn partial_window(&mut self) -> (State, FiringId, FiringId) {
        let state = self.turn(
            start(graph()),
            Event::Started {
                context: Rc::new(json!({"params": {"items": ["one", "two", "three"]}})),
                entry: None,
                execution: 0,
                max_executions: 1,
            },
        );
        let state = self.turn(
            state,
            Event::Admitted {
                firing: None,
                attempt: 0,
                decision: Admission::Admit,
            },
        );
        let plan = self.admissions()[0];
        let state = self.run(state, plan, 0);
        let mut review = Node::new("review");
        review.fanout = Some(Fanout {
            items: "params.items".to_owned(),
            max_parallel: 2,
            ..Fanout::default()
        });
        review.retry = Retry {
            attempts: 2,
            initial_ms: 250,
            max_ms: 1000,
            factor: 2,
            ..Retry::default()
        };
        let state = self.finish(state, plan, append(review));
        let resolve = self
            .last()
            .commands
            .iter()
            .find(|command| {
                matches!(command,
                    Command::Resolve { firing, groups, .. } if *firing == plan && groups.len() == 1
                )
            })
            .expect("producer route awaiting host choice");
        assert!(owed(&state).contains(resolve));
        self.checkpoint(&state);
        let state = self.route(state, plan);
        assert!(self.last().records.iter().any(|record| matches!(record,
            Record::Expanded { node, copies, .. } if *node == NodeId::new(2)
                && copies == &vec![vec![NodeId::new(3)], vec![NodeId::new(4)], vec![NodeId::new(5)]]
        )));
        let [first, second] = self.admissions()[..] else {
            panic!("only two copies should enter the window");
        };
        self.checkpoint(&state);
        let state = self.run(state, first, 3);
        let state = self.run(state, second, 4);
        let state = self.succeed(state, second);
        let [third] = self.admissions()[..] else {
            panic!("only the parked copy should advance");
        };
        self.checkpoint(&state);
        let state = self.run(state, third, 5);
        (state, first, third)
    }
}

#[test]
fn recovered_window_releases_deferred_route_once_and_preserves_growth_ids() {
    let mut trace = Trace::default();
    let (state, first, third) = trace.partial_window();
    let state = trace.succeed(state, first);
    assert!(trace.admissions().is_empty());
    trace.checkpoint(&state);
    let state = trace.succeed(state, third);
    let [publish] = trace.admissions()[..] else {
        panic!("expected one continuation after the final copy");
    };
    let state = trace.run(state, publish, 1);
    let state = trace.finish(state, publish, append(Node::new("audit")));
    trace.checkpoint(&state);
    let state = trace.route(state, publish);
    let [audit] = trace.admissions()[..] else {
        panic!("expected one audit");
    };
    let state = trace.run(state, audit, 6);
    let state = trace.succeed(state, audit);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
    trace.verify(RunStatus::Success);
}

#[test]
fn recovered_root_cancel_ignores_late_retry_while_sibling_drains() {
    let mut trace = Trace::default();
    let (state, first, third) = trace.partial_window();
    let state = trace.finish(state, first, Outcome::new(Status::Failure, json!("busy")));
    assert!(owed(&state).contains(&Command::Retry {
        firing: first,
        attempt: 1,
        delay_ms: 250,
    }));
    trace.checkpoint(&state);
    let state = trace.turn(state, Event::Cancel(Target::Root));
    assert!(trace.last().commands.contains(&Command::Control {
        firing: third,
        control: Control::Cancel,
    }));
    assert!(
        !owed(&state)
            .iter()
            .any(|cmd| matches!(cmd, Command::Retry { .. }))
    );
    trace.checkpoint(&state);
    let state = trace.route(state, first);
    trace.checkpoint(&state);
    let state = trace.turn(
        state,
        Event::Elapsed {
            firing: first,
            attempt: 1,
        },
    );
    assert!(trace.last().commands.is_empty());
    let state = trace.finish(state, third, Outcome::new(Status::Cancelled, json!(null)));
    let state = trace.route(state, third);
    let continuation = trace
        .last()
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve { firing, .. } => Some(*firing),
            _ => None,
        })
        .expect("cancelled continuation must resolve without starting");
    assert_eq!(state.attempt(continuation), Some((NodeId::new(1), 1)));
    let state = trace.route(state, continuation);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Cancelled);
    trace.verify(RunStatus::Cancelled);
}
