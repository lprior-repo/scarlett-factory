use scarlett_flow::{
    check,
    engine::{
        Admission, Command, Event, Out, Outcome, Record, RunStatus, Status, apply, start,
    },
    graph::{Graph, Node, Scope},
    ids::{FiringId, NodeId, ScopeId},
};
use serde_json::json;

fn retry_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut node = Node::new("retry");
    node.scope = ScopeId::new(0);
    node.retry.attempts = 2;
    node.retry.initial_ms = 1;
    Ok(check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))?)
}

fn turn(state: scarlett_flow::State, event: Event) -> (scarlett_flow::State, Out) {
    apply(state, event, Out::default())
}

#[test]
fn stale_scope_failure_during_retry_wait_preserves_hold_for_readmission() -> Result<(), String> {
    let firing = FiringId::new(1);
    let (state, out) = turn(
        start(retry_graph()?),
        Event::Started {
            context: std::rc::Rc::new(json!({"request": "scope-wait-ack"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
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
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 1
        }]
    );

    let (state, out) = turn(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Acquire(scope), Command::Start { firing: id, attempt: 1, .. }]
            if *scope == ScopeId::new(0) && *id == firing
    ));

    let (state, out) = turn(state, Event::StepStarted { firing, attempt: 1 });
    assert!(out.commands.is_empty());
    let (state, out) = turn(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"temporary": true})),
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 1,
        }]
    );

    let (state, out) = turn(state, Event::ScopeFailed(ScopeId::new(0)));
    assert_eq!(
        out.records,
        vec![Record::Host(Event::ScopeFailed(ScopeId::new(0))),]
    );
    assert!(out.commands.is_empty());
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));

    let (state, out) = turn(state, Event::Elapsed { firing, attempt: 1 });
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 2,
        }]
    );

    let (state, out) = turn(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 2,
            decision: Admission::Admit,
        },
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Start { firing: id, attempt: 2, .. }] if *id == firing
    ));
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Acquire(_)))
    );

    let (state, out) = turn(state, Event::StepStarted { firing, attempt: 2 });
    assert!(out.commands.is_empty());
    let (state, out) = turn(
        state,
        Event::Finished {
            firing,
            attempt: 2,
            outcome: Outcome::new(Status::Success, json!({"done": true})),
        },
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing: id, groups, .. } if *id == firing && groups.is_empty()
    )));

    let (state, out) = turn(
        state,
        Event::Routed {
            firing,
            attempt: 2,
            choices: Vec::new(),
        },
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.errors().is_empty());
    assert_eq!(
        out.commands
            .iter()
            .filter(
                |command| matches!(command, Command::Release(scope) if *scope == ScopeId::new(0))
            )
            .count(),
        1
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Success,
            ..
        }
    )));
    Ok(())
}

#[test]
fn scope_waits_for_routing_acknowledgement_before_releasing() -> Result<(), String> {
    let firing = FiringId::new(1);
    let (state, out) = turn(        start(retry_graph()?), Event::Started {
        context: std::rc::Rc::new(json!({"request": "scope-wait-ack"})),
        entry: None,
        execution: 1,
        max_executions: 1,
    });
    assert_eq!(out.commands, vec![Command::Admit { firing: None, attempt: 0 }]);
    let (state, out) = turn(state, Event::Admitted {
        firing: None,
        attempt: 0,
        decision: Admission::Admit,
    });
    assert_eq!(out.commands, vec![Command::Admit { firing: Some(firing), attempt: 1 }]);
    let (state, out) = turn(state, Event::Admitted {
        firing: Some(firing),
        attempt: 1,
        decision: Admission::Admit,
    });
    assert!(matches!(out.commands.as_slice(), [Command::Acquire(scope), Command::Start { firing: id, attempt: 1, .. }] if *scope == ScopeId::new(0) && *id == firing));
    let (state, out) = turn(state, Event::StepStarted { firing, attempt: 1 });
    assert!(out.commands.is_empty());
    let (state, out) = turn(state, Event::Finished {
        firing,
        attempt: 1,
        outcome: Outcome::new(Status::Success, json!({"done": true})),
    });
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, groups, .. } if *id == firing && groups.is_empty())));
    assert!(!out.commands.iter().any(|command| matches!(command, Command::Release(_))));
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));
    let (state, out) = turn(state, Event::Routed { firing, attempt: 1, choices: Vec::new() });
    assert_eq!(state.status(), RunStatus::Success);
    assert_eq!(out.commands.iter().filter(|command| matches!(command, Command::Release(scope) if *scope == ScopeId::new(0))).count(), 1);
    assert!(out.commands.iter().any(|command| matches!(command, Command::Finish { status: RunStatus::Success, .. })));
    Ok(())
}
