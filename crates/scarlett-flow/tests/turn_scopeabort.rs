use scarlett_flow::{
    check,
    engine::*,
    graph::*,
    ids::{FiringId, ScopeId},
};
use serde_json::json;
use std::rc::Rc;

fn checked() -> Result<CheckedGraph, String> {
    let mut first = Node::new("first");
    first.scope = ScopeId::new(0);
    let mut second = Node::new("second");
    second.scope = ScopeId::new(0);
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![first, second],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn boot() -> Result<State, String> {
    let (state, out) = apply(
        start(checked()?),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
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
    Ok(state)
}

fn admit(state: State, firing: u32) -> (State, Out) {
    apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(firing)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    )
}

#[test]
fn optimistic_start_ignores_scope_notices_until_workers_finish() -> Result<(), String> {
    let (state, _) = admit(boot()?, 1);
    let (state, out) = apply(state, Event::Acquired(ScopeId::new(0)), Out::default());
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Acquired(ScopeId::new(0)))]
    );
    assert!(out.commands.is_empty());
    assert!(state.errors().is_empty());
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));

    let (state, out) = apply(state, Event::ScopeFailed(ScopeId::new(0)), Out::default());
    assert_eq!(
        out.records,
        vec![Record::Host(Event::ScopeFailed(ScopeId::new(0)))]
    );
    assert!(out.commands.is_empty());
    assert!(state.errors().is_empty());
    assert!(state.result(NodeId::new(0)).is_none());
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));

    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    assert!(out.commands.is_empty());
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"first": true})),
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, groups, .. }
            if *firing == FiringId::new(1) && groups.is_empty()
    )));
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| result.status),
        Some(Status::Success)
    );

    let (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert!(out.commands.is_empty());
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));

    let (state, out) = admit(state, 2);
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Start { firing, attempt: 1, .. }] if *firing == FiringId::new(2)
    ));
    let (state, out) = apply(state, Event::ScopeFailed(ScopeId::new(0)), Out::default());
    assert_eq!(
        out.records,
        vec![Record::Host(Event::ScopeFailed(ScopeId::new(0)))]
    );
    assert!(out.commands.is_empty());
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"second": true})),
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, groups, .. }
            if *firing == FiringId::new(2) && groups.is_empty()
    )));
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Success)
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Success,
            ..
        }
    )));
    assert!(state.held().next().is_none());
    Ok(())
}

#[test]
fn unknown_and_idle_scope_notices_are_log_only() -> Result<(), String> {
    let (state, _) = apply(
        start(checked()?),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    let (state, out) = apply(state, Event::Acquired(ScopeId::new(0)), Out::default());
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Acquired(ScopeId::new(0)))]
    );
    assert!(out.commands.is_empty());
    let (state, out) = apply(state, Event::ScopeFailed(ScopeId::new(0)), Out::default());
    assert_eq!(
        out.records,
        vec![Record::Host(Event::ScopeFailed(ScopeId::new(0)))]
    );
    assert!(out.commands.is_empty());
    assert!(state.errors().is_empty());
    let (state, out) = apply(state, Event::Acquired(ScopeId::new(99)), Out::default());
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Acquired(ScopeId::new(99)))]
    );
    assert!(out.commands.is_empty());
    let (state, out) = apply(state, Event::ScopeFailed(ScopeId::new(99)), Out::default());
    assert_eq!(
        out.records,
        vec![Record::Host(Event::ScopeFailed(ScopeId::new(99)))]
    );
    assert!(out.commands.is_empty());
    assert!(state.errors().is_empty());
    Ok(())
}

fn retry_checked() -> Result<CheckedGraph, String> {
    let mut node = Node::new("retry");
    node.scope = ScopeId::new(0);
    node.retry.attempts = 2;
    node.retry.initial_ms = 1;
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

#[test]
fn scope_failure_notice_during_retry_does_not_cancel_retry() -> Result<(), String> {
    let (state, out) = apply(
        start(retry_checked()?),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let firing = FiringId::new(1);
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(
        matches!(out.commands.as_slice(), [Command::Acquire(scope), Command::Start { .. }] if *scope == ScopeId::new(0))
    );
    let (state, _) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"retry": true})),
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 1
        }]
    );
    let (state, out) = apply(state, Event::ScopeFailed(ScopeId::new(0)), Out::default());
    assert_eq!(
        out.records,
        vec![Record::Host(Event::ScopeFailed(ScopeId::new(0)))]
    );
    assert!(out.commands.is_empty());
    assert!(state.errors().is_empty());
    let (state, out) = apply(state, Event::Elapsed { firing, attempt: 1 }, Out::default());
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 2
        }]
    );
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 2,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(
        matches!(out.commands.as_slice(), [Command::Start { firing: id, attempt: 2, .. }] if *id == firing)
    );
    let (state, _) = apply(
        state,
        Event::StepStarted { firing, attempt: 2 },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 2,
            outcome: Outcome::new(Status::Success, json!({"done": true})),
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, groups, .. } if *id == firing && groups.is_empty())));
    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 2,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| result.status),
        Some(Status::Success)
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
fn late_scope_failure_preserves_running_work() -> Result<(), String> {
    let (state, _) = admit(boot()?, 1);
    let (state, out) = admit(state, 2);
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Start { firing, attempt: 1, .. }] if *firing == FiringId::new(2)
    ));
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    let (state, out) = apply(state, Event::ScopeFailed(ScopeId::new(0)), Out::default());
    assert_eq!(
        out.records,
        vec![Record::Host(Event::ScopeFailed(ScopeId::new(0)))]
    );
    assert!(out.commands.is_empty());
    assert!(state.errors().is_empty());
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));
    assert!(state.result(NodeId::new(0)).is_none());
    assert!(state.result(NodeId::new(1)).is_none());
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"running": true})),
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, groups, .. }
            if *firing == FiringId::new(1) && groups.is_empty()
    )));
    assert_eq!(
        state
            .result(NodeId::new(0))
            .map(|result| Rc::as_ref(&result.output)),
        Some(&json!({"running": true}))
    );
    let state = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    )
    .0;
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"second": true})),
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, groups, .. }
            if *firing == FiringId::new(2) && groups.is_empty()
    )));
    assert_eq!(
        state
            .result(NodeId::new(1))
            .map(|result| Rc::as_ref(&result.output)),
        Some(&json!({"second": true}))
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Success,
            ..
        }
    )));
    assert!(state.held().next().is_none());
    Ok(())
}

#[test]
fn scope_notice_after_finish_remains_an_error() -> Result<(), String> {
    let (state, _) = admit(boot()?, 1);
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!(true)),
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    let (state, _) = admit(state, 2);
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!(true)),
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert_eq!(state.status(), RunStatus::Success);
    let (state, out) = apply(state, Event::ScopeFailed(ScopeId::new(0)), Out::default());
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::ScopeFailed(ScopeId::new(0))),
            Record::Error(ErrorKind::AfterFinish)
        ]
    );
    assert_eq!(state.errors(), &[ErrorKind::AfterFinish]);
    Ok(())
}
