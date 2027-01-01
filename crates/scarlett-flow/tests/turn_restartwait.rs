use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn graph() -> Graph {
    let mut waiting = Node::new("waiting");
    waiting.retry = Retry {
        attempts: 2,
        initial_ms: 250,
        factor: 2,
        max_ms: 1000,
        classes: Vec::new(),
        accept_partial: false,
        ..Retry::default()
    };
    let mut restart = Node::new("restart");
    restart.join = Join::Any;
    let mut back = Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(0));
    back.restart = true;
    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("root"), waiting, restart],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
            back,
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    };
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    graph.nodes[2].groups = vec![Group::first(vec![EdgeId::new(2)])];
    graph
}
fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

#[test]
fn restart_cancels_waiting_retry_without_duplicate_work() -> Result<(), String> {
    let checked = check(graph()).map_err(|issues| format!("checker rejected: {issues:?}"))?;
    let (state, out) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"run": 9})),
            entry: None,
            execution: 0,
            max_executions: 2,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let root = FiringId::new(1);
    assert!(out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(firing), attempt: 1 } if *firing == root)));
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(0) && token.from == FiringId::new(0) && token.edge == EdgeId::new(u32::MAX) && token.payload.is_null())));
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(root),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(
        matches!(out.commands.as_slice(), [Command::Acquire(_), Command::Start { firing, .. }] if *firing == root)
    );
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: root,
            attempt: 1,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing: root,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"root": true})),
        },
    );
    assert!(out.commands.iter().any(|c| matches!(c, Command::Resolve { firing, groups, restart_allowed: true, .. } if *firing == root && groups.len() == 2)));
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: root,
            attempt: 1,
            choices: vec![
                Choice {
                    group: 0,
                    edge: Some(EdgeId::new(0)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
                Choice {
                    group: 1,
                    edge: Some(EdgeId::new(1)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
            ],
        },
    );
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(1) && token.from == root && token.edge == EdgeId::new(0) && *token.payload == json!({"root": true}))));
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(2) && token.from == root && token.edge == EdgeId::new(1) && *token.payload == json!({"root": true}))));
    let waiting = FiringId::new(2);
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(waiting),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|c| matches!(c, Command::Start { firing, node, .. } if *firing == waiting && *node == NodeId::new(1))));
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: waiting,
            attempt: 1,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing: waiting,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"retry": true})),
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing: waiting,
            attempt: 1,
            delay_ms: 250
        }]
    );
    let restart_firing = FiringId::new(3);
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(restart_firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|c| matches!(c, Command::Start { firing, node, .. } if *firing == restart_firing && *node == NodeId::new(2))));
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: restart_firing,
            attempt: 1,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing: restart_firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"restart": true})),
        },
    );
    assert!(out.commands.iter().any(|c| matches!(c, Command::Resolve { firing, restart_allowed: true, .. } if *firing == restart_firing)));
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: restart_firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(2)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    assert_eq!(out.commands.iter().filter(|c| matches!(c, Command::Finish { restart: Some(node), .. } if *node == NodeId::new(0))).count(), 1);
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Start { .. }))
    );
    assert!(
        !out.commands
            .iter()
            .any(|c| matches!(c, Command::Resolve { firing, .. } if *firing == waiting))
    );
    assert!(
        !out.commands
            .iter()
            .any(|c| matches!(c, Command::Start { .. }))
    );
    let (state, out) = apply_event(
        state,
        Event::Elapsed {
            firing: waiting,
            attempt: 1,
        },
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Elapsed {
            firing: waiting,
            attempt: 1
        })]
    );
    assert!(out.commands.is_empty());
    assert!(
        out.records
            .iter()
            .all(|record| matches!(record, Record::Host(Event::Elapsed { .. })))
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
    let (state, out) = apply_event(
        state,
        Event::Elapsed {
            firing: waiting,
            attempt: 1,
        },
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Failed);
    assert_eq!(out.commands, Vec::new());
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Elapsed {
                firing: waiting,
                attempt: 1
            }),
            Record::Error(ErrorKind::AfterFinish)
        ]
    );
    Ok(())
}
