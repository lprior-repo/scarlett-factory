use scarlett_flow::{check, engine::*, graph::*, ids::FiringId, splice::Splice};
use serde_json::json;

fn roots(nodes: Vec<Node>) -> Graph {
    Graph {
        params: Default::default(),
        env: Default::default(),
        entries: (0..nodes.len() as u32).map(NodeId::new).collect(),
        nodes,
        ..Graph::default()
    }
}

fn producer(name: &str, permission: Permission) -> Node {
    let mut node = Node::new(name);
    node.splice = permission;
    node
}

fn piece(name: &str) -> Graph {
    roots(vec![Node::new(name)])
}

fn splice(mode: Permission, pieces: Vec<Graph>) -> Outcome {
    let mut outcome = Outcome::new(Status::Success, json!("producer output"));
    outcome.splice = Some(Splice { mode, pieces });
    outcome
}

#[track_caller]
fn turn(state: State, event: Event) -> (State, Out) {
    let (state, out) = apply(state, event, Out::default());
    assert!(state.errors().is_empty(), "{:?}", out.records);
    (state, out)
}

fn admissions<const N: usize>(out: &Out) -> [FiringId; N] {
    let mut requests = out.commands.iter().filter_map(|command| match command {
        Command::Admit {
            firing: Some(id),
            attempt: 1,
        } => Some(*id),
        Command::Admit { .. } | Command::Start { .. } => panic!("unexpected {command:?}"),
        _ => None,
    });
    let ids = std::array::from_fn(|_| requests.next().expect("missing admission"));
    assert_eq!(requests.next(), None, "{:?}", out.commands);
    ids
}

fn begin<const N: usize>(graph: Graph) -> (State, [FiringId; N]) {
    let (state, out) = turn(
        start(check(graph).expect("valid fixture")),
        Event::default(),
    );
    assert_eq!(
        out.commands,
        [Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    let (state, out) = turn(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    (state, admissions(&out))
}

#[track_caller]
fn launch(state: State, firing: FiringId, attempt: u32, name: &str) -> State {
    let (state, out) = turn(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt,
            decision: Admission::Admit,
        },
    );
    assert!(
        out.commands.iter().any(|command| matches!(command,
            Command::Start { firing: id, attempt: n, node, scope, .. }
                if (*id, *n) == (firing, attempt)
                    && state.live().graph().nodes[node.as_usize()].name == name
                    && state.live().graph().nodes[node.as_usize()].scope == *scope
        )),
        "{:?}",
        out.commands
    );
    turn(state, Event::StepStarted { firing, attempt }).0
}

fn route(state: State, firing: FiringId, attempt: u32, finished: &Out) -> (State, Out) {
    let groups = finished
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve {
                firing: id,
                attempt: n,
                groups,
                ..
            } if (*id, *n) == (firing, attempt) => Some(groups),
            _ => None,
        })
        .expect("missing resolve");
    let choices = groups
        .iter()
        .map(|group| Choice {
            group: group.group,
            edge: group.candidates.first().map(|candidate| candidate.edge),
            draw: None,
            reason: None,
            blocked: false,
        })
        .collect();
    turn(
        state,
        Event::Routed {
            firing,
            attempt,
            choices,
        },
    )
}

fn complete(state: State, firing: FiringId, attempt: u32, outcome: Outcome) -> (State, Out) {
    let (state, out) = turn(
        state,
        Event::Finished {
            firing,
            attempt,
            outcome,
        },
    );
    let [] = admissions(&out);
    assert!(!out.records.iter().any(|record| matches!(record,
        Record::Emitted { token, .. } if token.from == firing
    )));
    route(state, firing, attempt, &out)
}

fn succeed(state: State, firing: FiringId) -> (State, Out) {
    complete(
        state,
        firing,
        1,
        Outcome::new(Status::Success, json!("done")),
    )
}

fn retry(state: State, firing: FiringId, outcome: Outcome) -> State {
    let (state, out) = turn(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome,
        },
    );
    assert!(matches!(out.commands.as_slice(),
        [Command::Retry { firing: id, attempt: 1, .. }] if *id == firing
    ));
    state
}

#[test]
fn replace_all_retires_unfinished_work_and_ignores_late_completion() {
    let (state, [owner, replacer]) = begin(roots(vec![
        producer("owner", Permission::Append),
        producer("replacer", Permission::ReplaceAll),
    ]));
    let state = launch(state, owner, 1, "owner");
    let state = launch(state, replacer, 1, "replacer");
    let mut waiting = piece("waiting");
    waiting.nodes[0].retry.attempts = 2;
    let children = vec![
        piece("history"),
        piece("running"),
        waiting,
        piece("pending"),
    ];
    let (state, out) = complete(state, owner, 1, splice(Permission::Append, children));
    let [history, running, waiting, _pending] = admissions(&out);
    let (state, _) = succeed(launch(state, history, 1, "history"), history);
    let state = launch(state, running, 1, "running");
    let state = launch(state, waiting, 1, "waiting");
    let state = retry(state, waiting, Outcome::new(Status::Failure, json!(null)));

    let (state, finished) = turn(
        state,
        Event::Finished {
            firing: replacer,
            attempt: 1,
            outcome: splice(Permission::ReplaceAll, vec![piece("new")]),
        },
    );
    assert!(finished.commands.contains(&Command::Control {
        firing: running,
        control: Control::Kill,
    }));
    let (state, out) = route(state, replacer, 1, &finished);
    let [new] = admissions(&out);

    assert!(state.live().active(NodeId::new(2)));
    assert_eq!(
        state.result(NodeId::new(2)).unwrap().output.as_str(),
        Some("done")
    );
    assert!(!state.live().active(NodeId::new(3)));
    assert!(!state.live().active(NodeId::new(4)));
    assert!(!state.live().active(NodeId::new(5)));
    assert!(state.live().active(NodeId::new(6)));

    let state = launch(state, new, 1, "new");
    let (state, _) = turn(
        state,
        Event::Finished {
            firing: running,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!("late")),
        },
    );
    assert!(state.result(NodeId::new(3)).is_none());
    assert!(state.result(NodeId::new(4)).is_none());
    assert!(state.result(NodeId::new(5)).is_none());
    let (state, _) = succeed(state, new);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
}
