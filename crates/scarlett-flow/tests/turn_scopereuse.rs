use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

#[test]
fn sibling_admissions_acquire_once_and_release_after_both_complete() {
    let mut graph = Graph::default();
    graph.scopes.push(Scope {
        name: "shared".to_owned(),
        parent: Some(ScopeId::new(0)),
    });
    let mut root = Node::new("root");
    root.groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    graph.nodes.push(root);
    let mut left = Node::new("left");
    left.scope = ScopeId::new(1);
    graph.nodes.push(left);
    let mut right = Node::new("right");
    right.scope = ScopeId::new(1);
    graph.nodes.push(right);
    graph
        .edges
        .push(Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)));
    graph
        .edges
        .push(Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)));
    graph.entries.push(NodeId::new(0));
    graph.finish = Some(NodeId::new(2));

    let checked = match check(graph) {
        Ok(checked) => checked,
        Err(issues) => {
            assert!(issues.is_empty(), "graph rejected: {issues:?}");
            return;
        }
    };
    let mut state = start(checked);
    let mut out = Out::default();

    (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"request": "siblings"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        out,
    );
    assert!(
        matches!(out.records.first(), Some(Record::Host(Event::Started { context, .. })) if &**context == &json!({"request": "siblings"}))
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );

    (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    assert!(
        matches!(out.records.get(1), Some(Record::Emitted { to, token }) if *to == NodeId::new(0) && token.from == FiringId::new(0) && token.payload == Rc::new(json!(null)))
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1
        }]
    );

    (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    assert!(
        matches!(out.commands.as_slice(), [Command::Acquire(scope), Command::Start { firing, node, .. }] if *scope == ScopeId::new(0) && *firing == FiringId::new(1) && *node == NodeId::new(0))
    );

    (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"root": true})),
        },
        out,
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing, attempt, .. } if *firing == FiringId::new(1) && *attempt == 1)));

    (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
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
        out,
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Admit {
                firing: Some(FiringId::new(2)),
                attempt: 1
            },
            Command::Admit {
                firing: Some(FiringId::new(3)),
                attempt: 1
            },
        ]
    );
    assert!(
        matches!(out.records.get(1), Some(Record::Applied { firing, group: 0, edge: Some(edge) }) if *firing == FiringId::new(1) && *edge == EdgeId::new(0))
    );
    assert!(
        matches!(out.records.get(2), Some(Record::Applied { firing, group: 1, edge: Some(edge) }) if *firing == FiringId::new(1) && *edge == EdgeId::new(1))
    );
    assert!(
        matches!(out.records.get(3), Some(Record::Emitted { to, token }) if *to == NodeId::new(1) && token.from == FiringId::new(1) && token.payload == Rc::new(json!({"root": true})))
    );
    assert!(
        matches!(out.records.get(4), Some(Record::Emitted { to, token }) if *to == NodeId::new(2) && token.from == FiringId::new(1) && token.payload == Rc::new(json!({"root": true})))
    );

    (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    assert!(
        matches!(out.commands.as_slice(), [Command::Acquire(scope), Command::Start { firing, node, .. }] if *scope == ScopeId::new(1) && *firing == FiringId::new(2) && *node == NodeId::new(1))
    );

    (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(3)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    assert!(
        matches!(out.commands.as_slice(), [Command::Start { firing, node, .. }] if *firing == FiringId::new(3) && *node == NodeId::new(2))
    );

    (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!("left")),
        },
        out,
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing, attempt, groups, .. } if *firing == FiringId::new(2) && *attempt == 1 && groups.is_empty())));

    (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: Vec::new(),
        },
        out,
    );
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Release(scope) if *scope == ScopeId::new(1)))
    );

    (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(3),
            attempt: 1,
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(3),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!("right")),
        },
        out,
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing, attempt, groups, .. } if *firing == FiringId::new(3) && *attempt == 1 && groups.is_empty())));

    (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(3),
            attempt: 1,
            choices: Vec::new(),
        },
        out,
    );
    let release = out
        .commands
        .iter()
        .position(|command| *command == Command::Release(ScopeId::new(1)));
    let finish = out.commands.iter().position(|command| {
        matches!(
            command,
            Command::Finish {
                status: RunStatus::Success,
                ..
            }
        )
    });
    assert!(release.is_some());
    assert!(finish.is_some());
    match (release, finish) {
        (Some(release), Some(finish)) => assert!(release < finish),
        _ => assert!(false, "release and successful finish must both be emitted"),
    }
    assert_eq!(
        out.commands
            .iter()
            .filter(|command| **command == Command::Release(ScopeId::new(1)))
            .count(),
        1
    );
    assert_eq!(state.status(), RunStatus::Success);
}
