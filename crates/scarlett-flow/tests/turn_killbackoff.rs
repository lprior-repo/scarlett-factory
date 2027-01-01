use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn retry_graph() -> Graph {
    let mut node = Node::new("work");
    node.retry = Retry {
        attempts: 2,
        initial_ms: 250,
        factor: 2,
        max_ms: 1000,
        classes: Vec::new(),
        accept_partial: false,
        ..Retry::default()
    };
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    }
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    scarlett_flow::engine::apply(state, event, Out::default())
}

fn retry_pending() -> Result<(State, FiringId), String> {
    let checked = check(retry_graph())
        .map_err(|issues| format!("retry graph rejected: {} issues", issues.len()))?;
    let (state, out) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"request":"kill-backoff"})),
            entry: Some(NodeId::new(0)),
            execution: 1,
            max_executions: 1,
        },
    );
    if out.commands
        != [Command::Admit {
            firing: None,
            attempt: 0,
        }]
    {
        return Err("initial admission was not requested".to_owned());
    }
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let firing = FiringId::new(1);
    if out.commands
        != [Command::Admit {
            firing: Some(firing),
            attempt: 1,
        }]
    {
        return Err("entry admission was not requested".to_owned());
    }
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if !out.commands.iter().any(
        |command| matches!(command, Command::Start { firing: id, attempt: 1, .. } if *id == firing),
    ) {
        return Err("entry work did not start".to_owned());
    }
    let (state, out) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    if !out.commands.is_empty() {
        return Err("step start emitted unexpected work".to_owned());
    }
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"code":"temporary"})),
        },
    );
    if out.commands
        != [Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 250,
        }]
    {
        return Err("failure did not schedule the retry".to_owned());
    }
    Ok((state, firing))
}

#[test]
fn root_kill_clears_pending_retry_and_releases_scope() -> Result<(), String> {
    let (state, firing) = retry_pending()?;
    let (state, killed) = apply_event(state, Event::Kill(Target::Root));
    assert_eq!(
        killed.records,
        vec![Record::Host(Event::Kill(Target::Root))]
    );
    assert_eq!(
        killed.commands,
        vec![
            Command::Release(ScopeId::new(0)),
            Command::Finish {
                status: RunStatus::Cancelled,
                restart: None,
                never_ran: Vec::new()
            },
        ]
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    assert_eq!(state.held().collect::<Vec<_>>(), Vec::<ScopeId>::new());
    assert_eq!(state.errors(), &[]);
    let result = state
        .result(NodeId::new(0))
        .ok_or_else(|| "killed retrying node has no result".to_owned())?;
    assert_eq!(result.status, Status::Cancelled);
    assert_eq!(result.generation, 0);
    assert_eq!(result.attempts, 1);
    assert_eq!(&*result.output, &serde_json::Value::Null);

    let (state, first_late) = apply_event(state, Event::Elapsed { firing, attempt: 2 });
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert_eq!(
        first_late.records,
        vec![
            Record::Host(Event::Elapsed { firing, attempt: 2 }),
            Record::Error(ErrorKind::AfterFinish),
        ]
    );
    assert!(first_late.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::AfterFinish]);

    let (state, second_late) = apply_event(state, Event::Elapsed { firing, attempt: 2 });
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert_eq!(
        second_late.records,
        vec![
            Record::Host(Event::Elapsed { firing, attempt: 2 }),
            Record::Error(ErrorKind::AfterFinish),
        ]
    );
    assert!(second_late.commands.is_empty());
    assert_eq!(
        state.errors(),
        &[ErrorKind::AfterFinish, ErrorKind::AfterFinish]
    );
    Ok(())
}

#[test]
fn group_kill_retry_wait_ignores_one_late_elapsed_and_keeps_sibling_live() -> Result<(), String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("root"), Node::new("retry"), Node::new("live")];
    graph.nodes[1].retry = Retry {
        attempts: 2,
        initial_ms: 250,
        factor: 2,
        max_ms: 1000,
        classes: Vec::new(),
        accept_partial: false,
        ..Retry::default()
    };
    graph.nodes[1].cancel_group = Some("first".to_owned());
    graph.nodes[2].cancel_group = Some("second".to_owned());
    graph.edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
    ];
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    graph.entries = vec![NodeId::new(0)];
    let checked = check(graph).map_err(|_| "parallel retry graph rejected".to_owned())?;
    let (mut state, mut out) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"request":"probe_waitfail"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let root = FiringId::new(1);
    (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(root),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    (state, out) = apply_event(
        state,
        Event::StepStarted {
            firing: root,
            attempt: 1,
        },
    );
    (state, out) = apply_event(
        state,
        Event::Finished {
            firing: root,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"root":true})),
        },
    );
    let choices = vec![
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
    ];
    (state, out) = apply_event(
        state,
        Event::Routed {
            firing: root,
            attempt: 1,
            choices,
        },
    );
    let retry = FiringId::new(2);
    let live = FiringId::new(3);
    for (firing, node) in [(retry, NodeId::new(1)), (live, NodeId::new(2))] {
        (state, out) = apply_event(
            state,
            Event::Admitted {
                firing: Some(firing),
                attempt: 1,
                decision: Admission::Admit,
            },
        );
        if !out.commands.iter().any(|command| matches!(command, Command::Start { firing: id, node: actual, attempt: 1, .. } if *id == firing && *actual == node)) {
            return Err("parallel work did not start".to_owned());
        }
        (state, out) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    }
    (state, out) = apply_event(
        state,
        Event::Finished {
            firing: retry,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"code":"temporary"})),
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing: retry,
            attempt: 1,
            delay_ms: 250
        }]
    );
    let (state, killed) = apply_event(state, Event::Kill(Target::Group("first".to_owned())));
    assert_eq!(
        killed.records,
        vec![Record::Host(Event::Kill(Target::Group("first".to_owned())))]
    );
    assert_eq!(
        killed.commands,
        vec![Command::Control {
            firing: retry,
            control: Control::Kill,
        }]
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert!(!state.finished());
    let retry_result = state
        .result(NodeId::new(1))
        .ok_or_else(|| "killed retrying group has no result".to_owned())?;
    assert_eq!(retry_result.status, Status::Cancelled);
    assert_eq!(retry_result.generation, 0);
    assert_eq!(retry_result.attempts, 1);
    assert_eq!(&*retry_result.output, &serde_json::Value::Null);
    assert!(state.result(NodeId::new(2)).is_none());
    let (state, out) = apply_event(
        state,
        Event::Elapsed {
            firing: retry,
            attempt: 1,
        },
    );
    assert!(!state.finished());
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Elapsed {
            firing: retry,
            attempt: 1
        })]
    );
    assert!(out.commands.is_empty());
    let (state, out) = apply_event(
        state,
        Event::Elapsed {
            firing: retry,
            attempt: 1,
        },
    );
    assert!(!state.finished());
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Elapsed {
                firing: retry,
                attempt: 1
            }),
            Record::Error(ErrorKind::UnknownFiring),
        ]
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::UnknownFiring]);
    Ok(())
}
