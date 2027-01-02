use scarlett_flow::{
    check, engine::*, graph::*, ids::FiringId, simulation::Simulation, splice::Splice,
};
use serde_json::json;

fn producer(name: &str) -> Node {
    let mut node = Node::new(name);
    node.splice = Permission::Append;
    node
}

fn chain(mut nodes: Vec<Node>) -> Graph {
    let mut edges = Vec::new();
    for i in 1..nodes.len() {
        let from = (i - 1) as u32;
        let id = EdgeId::new(from);
        nodes[i - 1].groups.push(Group::first(vec![id]));
        edges.push(Edge::new(id, NodeId::new(from), NodeId::new(i as u32)));
    }
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    }
}

type Turn = (State, Out);

fn send((state, out): Turn, event: Event) -> Turn {
    let (state, mut out) = apply(state, event, out);
    assert!(state.errors().is_empty(), "{:?}", out.records);
    out.commands
        .retain(|c| !matches!(c, Command::Acquire(_) | Command::Release(_)));
    (state, out)
}

fn begin(graph: Graph) -> Turn {
    let state = start(check(graph).expect("valid graph"));
    let turn = send((state, Out::default()), Event::default());
    assert_eq!(
        turn.1.commands,
        [Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    send(
        turn,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    )
}

fn admission(command: &Command) -> FiringId {
    match command {
        Command::Admit {
            firing: Some(id),
            attempt: 1,
        } => *id,
        _ => panic!("expected first admission, got {command:?}"),
    }
}

fn only(turn: &Turn) -> FiringId {
    assert_eq!(turn.1.commands.len(), 1, "{:?}", turn.1.commands);
    admission(&turn.1.commands[0])
}

fn run(turn: Turn, firing: FiringId, name: &str) -> Turn {
    let turn = send(
        turn,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let [
        Command::Start {
            firing: id,
            node,
            attempt: 1,
            ..
        },
    ] = turn.1.commands.as_slice()
    else {
        panic!("expected start of {name}, got {:?}", turn.1.commands);
    };
    assert_eq!(*id, firing);
    assert_eq!(turn.0.live().graph().nodes[node.as_usize()].name, name);
    let turn = send(turn, Event::StepStarted { firing, attempt: 1 });
    assert!(turn.1.commands.is_empty());
    turn
}

fn route(turn: Turn) -> Turn {
    let [
        Command::Resolve {
            firing,
            attempt: 1,
            groups,
            ..
        },
    ] = turn.1.commands.as_slice()
    else {
        panic!("expected only resolution, got {:?}", turn.1.commands);
    };
    let event = Event::Routed {
        firing: *firing,
        attempt: 1,
        choices: groups
            .iter()
            .map(|group| Choice {
                group: group.group,
                edge: Some(group.candidates[0].edge),
                draw: None,
                reason: None,
                blocked: false,
            })
            .collect(),
    };
    send(turn, event)
}

fn finish(turn: Turn, firing: FiringId, pieces: Vec<Graph>) -> Turn {
    let mut outcome = Outcome::new(Status::Success, json!(firing.get()));
    if !pieces.is_empty() {
        outcome.splice = Some(Splice {
            mode: Permission::Append,
            pieces,
        });
    }
    route(send(
        turn,
        Event::Finished {
            firing,
            attempt: 1,
            outcome,
        },
    ))
}

fn complete(turn: Turn, firing: FiringId, name: &str) {
    let (state, out) = finish(run(turn, firing, name), firing, vec![]);
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Finish {
            status: RunStatus::Success,
            ..
        }]
    ));
    assert!(state.finished());
}

fn append(pieces: Vec<Graph>) -> (Turn, FiringId) {
    let turn = begin(chain(vec![producer("parent"), Node::new("downstream")]));
    let parent = only(&turn);
    (finish(run(turn, parent, "parent"), parent, pieces), parent)
}

fn downstream(turn: Turn, parent: FiringId) {
    let firing = only(&turn);
    let mut tokens = turn.1.records.iter().filter_map(|record| match record {
        Record::Emitted { to, token } if *to == NodeId::new(1) => Some(token),
        _ => None,
    });
    let token = tokens.next().expect("deferred parent token");
    assert_eq!(token.from, parent);
    assert_eq!(*token.payload, json!(parent.get()));
    assert!(tokens.next().is_none());
    complete(turn, firing, "downstream");
}

#[test]
fn nested_additions_release_inner_then_outer_continuation() {
    let child = chain(vec![producer("child"), Node::new("child-tail")]);
    let (turn, parent) = append(vec![child]);
    let child = only(&turn);
    let mut skipped = Node::new("skipped");
    skipped.condition = Some("false".into());
    let nested = chain(vec![Node::new("grandchild"), skipped]);
    let turn = finish(run(turn, child, "child"), child, vec![nested]);
    let grandchild = only(&turn);
    let turn = finish(run(turn, grandchild, "grandchild"), grandchild, vec![]);
    assert_eq!(
        turn.0.completions().last().unwrap().3.status,
        Status::Skipped
    );
    let turn = route(turn);
    let tail = only(&turn);
    let turn = finish(run(turn, tail, "child-tail"), tail, vec![]);
    downstream(turn, parent);
}

fn with_sibling() -> (Turn, FiringId) {
    let mut parent = producer("parent");
    parent.cancel_group = Some("branch".into());
    let mut sibling = Node::new("sibling");
    sibling.cancel_group = Some("other".into());
    let turn = begin(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![parent, sibling],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        ..Graph::default()
    });
    let [parent, sibling] = turn.1.commands.as_slice() else {
        panic!("expected both entry admissions");
    };
    let (parent, sibling) = (admission(parent), admission(sibling));
    let turn = run(run(turn, sibling, "sibling"), parent, "parent");
    let turn = finish(turn, parent, vec![chain(vec![producer("child")])]);
    (turn, sibling)
}

#[test]
fn group_cancel_settles_pending_child_without_starting_it() {
    let (turn, sibling) = with_sibling();
    let child = only(&turn);
    let turn = send(turn, Event::Cancel(Target::Group("branch".into())));
    assert!(
        matches!(turn.1.commands.as_slice(), [Command::Resolve { firing, .. }] if *firing == child)
    );
    assert_eq!(
        turn.0.completions().last().unwrap().3.status,
        Status::Cancelled
    );
    let turn = route(turn);
    assert!(turn.1.commands.is_empty());
    let (state, _) = finish(turn, sibling, vec![]);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
}

#[test]
fn group_stop_controls_running_grandchild_but_not_disjoint_running_sibling() {
    let target = Target::Group("branch".into());
    for (event, control) in [
        (Event::Cancel(target.clone()), Control::Cancel),
        (Event::Kill(target), Control::Kill),
    ] {
        let (turn, sibling) = with_sibling();
        let child = only(&turn);
        let nested = chain(vec![Node::new("grandchild")]);
        let turn = finish(run(turn, child, "child"), child, vec![nested]);
        let firing = only(&turn);
        let turn = send(run(turn, firing, "grandchild"), event);
        let kill = control == Control::Kill;
        assert_eq!(turn.1.commands, [Command::Control { firing, control }]);
        let turn = send(
            turn,
            Event::Finished {
                firing,
                attempt: 1,
                outcome: Outcome::new(Status::Cancelled, json!(null)),
            },
        );
        let turn = if kill { turn } else { route(turn) };
        assert!(turn.1.commands.is_empty());
        let (state, _) = finish(turn, sibling, vec![]);
        assert!(state.finished());
        assert_eq!(state.status(), RunStatus::Success);
        assert_eq!(
            state.result(NodeId::new(1)).unwrap().status,
            Status::Success
        );
    }
}

#[test]
fn nested_request_cannot_use_the_ancestors_stronger_permission() {
    let mut parent = producer("parent");
    parent.splice = Permission::ReplacePending;
    let turn = begin(chain(vec![parent]));
    let parent = only(&turn);
    let turn = finish(
        run(turn, parent, "parent"),
        parent,
        vec![chain(vec![producer("child")])],
    );
    let child = only(&turn);
    let turn = run(turn, child, "child");
    let mut outcome = Outcome::new(Status::Success, json!(null));
    outcome.splice = Some(Splice {
        mode: Permission::ReplacePending,
        pieces: vec![chain(vec![Node::new("forbidden")])],
    });
    let (state, _) = route(send(
        turn,
        Event::Finished {
            firing: child,
            attempt: 1,
            outcome,
        },
    ));
    let rejected = state.result_outcome(NodeId::new(1)).unwrap();
    assert_eq!(rejected.status, Status::Failure);
    assert_eq!(rejected.class.as_deref(), Some("invalid_splice"));
    assert_eq!(state.live().graph().nodes.len(), 2);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Failed);
}

#[test]
fn continuation_waits_for_every_chain_in_reverse_and_seeded_schedules() {
    for width in 1..=4 {
        for seed in 0..=8 {
            schedule(width, seed);
        }
    }
}

fn schedule(width: usize, seed: u64) {
    let mut rng = Simulation::new(seed);
    let pieces = (0..width)
        .map(|branch| {
            chain(
                (0..=branch)
                    .map(|i| Node::new(format!("b{branch}-{i}")))
                    .collect(),
            )
        })
        .collect();
    let (mut turn, parent) = append(pieces);
    assert_eq!(turn.1.commands.len(), width);
    let entries: Vec<_> = turn.1.commands.iter().map(admission).collect();
    let mut live = Vec::new();
    for (branch, firing) in entries.into_iter().enumerate() {
        turn = run(turn, firing, &format!("b{branch}-0"));
        live.push((branch, 0, firing));
    }
    while !live.is_empty() {
        let index = if seed == 0 {
            live.len() - 1
        } else {
            rng.choose(live.len() as u32).unwrap() as usize
        };
        let (branch, depth, firing) = live.swap_remove(index);
        turn = finish(turn, firing, vec![]);
        let mut next = depth + 1;
        while next <= branch {
            let firing = only(&turn);
            let name = format!("b{branch}-{next}");
            if seed == 0 || rng.choose(3) != Some(0) {
                turn = run(turn, firing, &name);
                live.push((branch, next, firing));
                break;
            }
            turn = send(
                turn,
                Event::Admitted {
                    firing: Some(firing),
                    attempt: 1,
                    decision: Admission::Skip(Outcome::new(Status::Skipped, json!(null))),
                },
            );
            let (node, _, _, outcome) = turn.0.completions().last().unwrap();
            assert_eq!(turn.0.live().graph().nodes[node.as_usize()].name, name);
            assert_eq!(outcome.status, Status::Skipped);
            turn = route(turn);
            next += 1;
        }
        if next > branch && !live.is_empty() {
            assert!(turn.1.commands.is_empty(), "width={width}, seed={seed}");
        }
    }
    downstream(turn, parent);
}
