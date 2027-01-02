use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn checked_graph(two_children: bool) -> Result<scarlett_flow::CheckedGraph, String> {
    let mut root = Node::new("root");
    root.groups = if two_children {
        vec![
            Group::first(vec![EdgeId::new(0)]),
            Group::first(vec![EdgeId::new(1)]),
        ]
    } else {
        vec![Group::first(vec![EdgeId::new(0)])]
    };
    let mut one = Node::new("one");
    one.cancel_group = Some("one".to_owned());
    let mut nodes = vec![root, one];
    let mut edges = vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))];
    if two_children {
        let mut two = Node::new("two");
        two.cancel_group = Some("two".to_owned());
        nodes.push(two);
        edges.push(Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)));
    }
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    scarlett_flow::engine::apply(state, event, Out::default())
}

fn root_admitted(two_children: bool) -> Result<(State, Out), String> {
    let (state, out) = apply_event(
        start(checked_graph(two_children)?),
        Event::Started {
            context: Rc::new(json!({"case":"prestart-kill"})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
    );
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if !out.commands.iter().any(
        |command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(1)),
    ) {
        return Err("root start was not emitted".to_owned());
    }
    Ok((state, out))
}

#[test]
fn root_kill_before_step_started_revokes_and_finishes() -> Result<(), String> {
    let (state, _) = root_admitted(false)?;
    let (state, killed) = apply_event(state, Event::Kill(Target::Root));
    assert_eq!(
        killed.commands,
        vec![Command::Control {
            firing: FiringId::new(1),
            control: Control::Kill,
        }]
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());
    assert_eq!(state.held().collect::<Vec<_>>(), vec![ScopeId::new(0)]);
    assert!(state.errors().is_empty());

    let (state, late) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    assert!(late.commands.is_empty());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());

    let outcome = Outcome::new(Status::Success, json!({"late":true}));
    let (state, finished) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome,
        },
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    assert!(
        finished
            .commands
            .iter()
            .any(|command| matches!(command, Command::Release(scope) if *scope == ScopeId::new(0)))
    );
    Ok(())
}

#[test]
fn empty_context_still_requires_root_admission_before_start() -> Result<(), String> {
    let (state, out) = apply_event(
        start(checked_graph(false)?),
        Event::Started {
            context: Rc::new(json!(null)),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
    );
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let (_, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(
        |command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(1))
    ));
    Ok(())
}

#[test]
fn killing_prestart_group_leaves_running_sibling_live() -> Result<(), String> {
    let (state, _) = root_admitted(true)?;
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"root":true})),
        },
    );
    let (state, routed) = apply_event(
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
    );
    let children: Vec<FiringId> = routed
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            } => Some(*firing),
            _ => None,
        })
        .collect();
    if children.len() != 2 {
        return Err("both sibling admissions were not emitted".to_owned());
    }
    let first = children[0];
    let second = children[1];
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: Some(first),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: Some(second),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, started) = apply_event(
        state,
        Event::StepStarted {
            firing: second,
            attempt: 1,
        },
    );
    assert!(started.commands.is_empty());

    let (state, sibling_finished) = apply_event(
        state,
        Event::Finished {
            firing: second,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"sibling":true})),
        },
    );
    assert!(
        sibling_finished
            .commands
            .iter()
            .any(|command| matches!(command, Command::Resolve { firing, .. } if *firing == second))
    );
    let (state, sibling_routed) = apply_event(
        state,
        Event::Routed {
            firing: second,
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert!(sibling_routed.commands.is_empty());
    assert!(!state.finished());

    let (state, killed) = apply_event(state, Event::Kill(Target::Group("one".to_owned())));
    assert_eq!(
        killed.commands,
        vec![Command::Control {
            firing: first,
            control: Control::Kill,
        }]
    );
    assert!(!state.finished());

    let (state, late) = apply_event(
        state,
        Event::StepStarted {
            firing: first,
            attempt: 1,
        },
    );
    assert!(late.commands.is_empty());
    assert!(!state.finished());
    assert_eq!(state.status(), RunStatus::Success);

    let outcome = Outcome::new(Status::Success, json!({"killed":true}));
    let (state, finished) = apply_event(
        state,
        Event::Finished {
            firing: first,
            attempt: 1,
            outcome,
        },
    );
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| &*result.output),
        Some(&json!({"killed":true}))
    );
    assert!(state.finished());
    assert!(
        finished
            .commands
            .iter()
            .all(|command| !matches!(command, Command::Resolve { firing, .. } if *firing == first))
    );
    Ok(())
}
