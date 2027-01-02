use scarlett_flow::{
    check,
    engine::{Admission, Command, Event, Out, Outcome, Record, RunStatus, Status, apply, start},
    graph::{Graph, Node, Scope},
    ids::{FiringId, NodeId, ScopeId},
};
use serde_json::json;
use std::rc::Rc;

fn graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut left = Node::new("left");
    left.scope = ScopeId::new(0);
    let mut right = Node::new("right");
    right.scope = ScopeId::new(0);
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![left, right],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn turn(state: scarlett_flow::State, event: Event) -> (scarlett_flow::State, Out) {
    apply(state, event, Out::default())
}

fn admitted_siblings() -> Result<scarlett_flow::State, String> {
    let (state, out) = turn(
        start(graph()?),
        Event::Started {
            context: Rc::new(json!({"case": "late-scope-hold"})),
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
        vec![
            Command::Admit {
                firing: Some(FiringId::new(1)),
                attempt: 1
            },
            Command::Admit {
                firing: Some(FiringId::new(2)),
                attempt: 1
            },
        ]
    );
    let (state, out) = turn(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Acquire(scope), Command::Start { firing, attempt: 1, .. }]
            if *scope == ScopeId::new(0) && *firing == FiringId::new(1)
    ));
    let (state, out) = turn(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Start { firing, attempt: 1, .. }] if *firing == FiringId::new(2)
    ));
    Ok(state)
}

#[test]
fn live_scope_failure_is_log_only_while_both_workers_finish() -> Result<(), String> {
    let (state, out) = turn(admitted_siblings()?, Event::Acquired(ScopeId::new(0)));
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Acquired(ScopeId::new(0)))]
    );
    assert!(out.commands.is_empty());
    assert!(state.errors().is_empty());
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));

    let (state, out) = turn(state, Event::ScopeFailed(ScopeId::new(0)));
    assert_eq!(
        out.records,
        vec![Record::Host(Event::ScopeFailed(ScopeId::new(0)))]
    );
    assert!(out.commands.is_empty());
    assert!(state.errors().is_empty());
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));

    let (state, out) = turn(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    assert!(out.commands.is_empty());

    let (state, out) = turn(state, Event::ScopeFailed(ScopeId::new(0)));
    assert_eq!(
        out.records,
        vec![Record::Host(Event::ScopeFailed(ScopeId::new(0)))]
    );
    assert!(out.commands.is_empty());
    assert!(state.errors().is_empty());
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));
    assert_eq!(state.result(NodeId::new(0)), None);
    assert_eq!(state.result(NodeId::new(1)), None);

    let (state, out) = turn(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"left": true})),
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command,
        Command::Resolve { firing, groups, .. } if *firing == FiringId::new(1) && groups.is_empty())));
    let (state, out) = turn(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert!(out.commands.is_empty());
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| result.status),
        Some(Status::Success)
    );

    let (state, out) = turn(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
    );
    assert!(out.commands.is_empty());
    let (state, out) = turn(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"right": true})),
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command,
        Command::Resolve { firing, groups, .. } if *firing == FiringId::new(2) && groups.is_empty())));
    let (state, out) = turn(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Success)
    );
    assert_eq!(out.commands, vec![
        Command::Release(ScopeId::new(0)),
        Command::Finish { status: RunStatus::Success, restart: None, never_ran: Vec::new() },
    ]);
    assert!(state.held().next().is_none());
    assert!(state.errors().is_empty());
    Ok(())
}

#[test]
fn out_of_range_scope_events_preserve_held_scope_while_step_runs() -> Result<(), String> {
    let (state, out) = turn(
        admitted_siblings()?,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    assert!(out.commands.is_empty());

    let (state, out) = turn(state, Event::Acquired(ScopeId::new(99)));
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Acquired(ScopeId::new(99)))]
    );
    assert!(out.commands.is_empty());
    assert!(state.errors().is_empty());
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));

    let (state, out) = turn(state, Event::ScopeFailed(ScopeId::new(7)));
    assert_eq!(
        out.records,
        vec![Record::Host(Event::ScopeFailed(ScopeId::new(7)))]
    );
    assert!(out.commands.is_empty());
    assert!(state.errors().is_empty());
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));

    let (state, out) = turn(state, Event::Acquired(ScopeId::new(0)));
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Acquired(ScopeId::new(0)))]
    );
    assert!(out.commands.is_empty());
    assert!(state.errors().is_empty());
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));

    let (state, out) = turn(state, Event::ScopeFailed(ScopeId::new(0)));
    assert_eq!(
        out.records,
        vec![Record::Host(Event::ScopeFailed(ScopeId::new(0)))]
    );
    assert!(out.commands.is_empty());
    assert!(state.errors().is_empty());
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));

    let (state, out) = turn(
        state,
        Event::Progress {
            firing: FiringId::new(1),
            attempt: 1,
            value: json!({"step": "running"}),
        },
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Progress {
            firing: FiringId::new(1),
            attempt: 1,
            value: json!({"step": "running"}),
        })]
    );
    assert!(out.commands.is_empty());
    assert!(state.errors().is_empty());
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));
    Ok(())
}
