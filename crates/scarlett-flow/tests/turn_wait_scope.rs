use std::rc::Rc;

use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;

fn graph() -> Graph {
    let mut retry = Node::new("retry");
    retry.scope = ScopeId::new(1);
    retry.retry = Retry {
        attempts: 2,
        initial_ms: 25,
        factor: 2,
        max_ms: 100,
        classes: Vec::new(),
        accept_partial: false,
        ..Retry::default()
    };
    let mut other = Node::new("other");
    other.scope = ScopeId::new(2);
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![retry, other],
        edges: Vec::new(),
        scopes: vec![
            Scope::default(),
            Scope {
                name: "retry-scope".to_owned(),
                parent: Some(ScopeId::new(0)),
            },
            Scope {
                name: "other-scope".to_owned(),
                parent: Some(ScopeId::new(0)),
            },
        ],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        finish: None,
    }
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

#[test]
fn waiting_retry_keeps_scope_while_unrelated_scope_releases_once_in_order() -> Result<(), String> {
    let checked = check(graph()).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, out) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"case": "wait-scope"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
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
    assert_eq!(
        out.commands,
        vec![
            Command::Admit {
                firing: Some(FiringId::new(1)),
                attempt: 1,
            },
            Command::Admit {
                firing: Some(FiringId::new(2)),
                attempt: 1,
            },
        ]
    );

    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Acquire(scope), Command::Start { firing, node, attempt: 1, .. }]
            if *scope == ScopeId::new(1)
                && *firing == FiringId::new(1)
                && *node == NodeId::new(0)
    ));
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"retry": true})),
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing: FiringId::new(1),
            attempt: 1,
            delay_ms: 25,
        }]
    );

    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Acquire(scope), Command::Start { firing, node, attempt: 1, .. }]
            if *scope == ScopeId::new(2)
                && *firing == FiringId::new(2)
                && *node == NodeId::new(1)
    ));
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"other": true})),
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Resolve {
            firing: FiringId::new(2),
            attempt: 1,
            groups: Vec::new(),
            restart_allowed: false,
        }]
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert_eq!(out.commands, vec![Command::Release(ScopeId::new(2))]);

    let (state, out) = apply_event(
        state,
        Event::Elapsed {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 2,
        }]
    );
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 2,
            decision: Admission::Admit,
        },
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Start { firing, attempt: 2, scope, .. }]
            if *firing == FiringId::new(1) && *scope == ScopeId::new(1)
    ));
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Acquire(_)))
    );
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 2,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 2,
            outcome: Outcome::new(Status::Success, json!({"retry": false})),
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Resolve {
            firing: FiringId::new(1),
            attempt: 2,
            groups: Vec::new(),
            restart_allowed: false,
        }]
    );
    let (_, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 2,
            choices: Vec::new(),
        },
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Release(ScopeId::new(1)),
            Command::Finish {
                status: RunStatus::Success,
                restart: None,
                never_ran: Vec::new(),
            },
        ]
    );
    Ok(())
}


#[test]
fn retry_wait_inside_scope_does_not_release_scope_boundary() -> Result<(), String> {
    let checked = check(graph()).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, _) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"case": "wait-scope-boundary"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (_, out) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"retry": true})),
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing: FiringId::new(1),
            attempt: 1,
            delay_ms: 25,
        }]
    );
    Ok(())
}
